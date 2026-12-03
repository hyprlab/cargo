//! The control connection: commands out, replies in, every line of both in
//! the console, and the TLS that may wrap it.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;

use crate::i18n::{i18n, i18n_f};
use crate::remote::tls::{self, Tls};
use crate::remote::{Console, Error, ErrorKind, Result};

/// The TLS settings every connection of a session shares. Data connections
/// reuse the control connection's `ClientConfig` (and so its session
/// cache), because servers such as vsftpd and FileZilla Server refuse a
/// data connection that does not resume the control connection's session.
#[derive(Clone)]
pub struct TlsCtx {
    pub tls: Tls,
    pub name: ServerName<'static>,
}

impl TlsCtx {
    pub fn new(host: &str, verify: bool) -> Result<Self> {
        Ok(TlsCtx {
            tls: Tls::for_host(host, verify),
            name: tls::server_name(host)?,
        })
    }

    /// Run the client handshake over `tcp`.
    pub async fn handshake(
        &self,
        tcp: TcpStream,
        timeout: Duration,
    ) -> Result<TlsStream<TcpStream>> {
        match tokio::time::timeout(
            timeout,
            self.tls.connector().connect(self.name.clone(), tcp),
        )
        .await
        {
            Err(_) => Err(Error::connection(i18n(
                "The secure connection could not be set up in time.",
            ))),
            Ok(Err(e)) => Err(Error::connection(i18n_f(
                "The secure connection failed: {error}",
                &[("error", &e.to_string())],
            ))),
            Ok(Ok(s)) => Ok(s),
        }
    }
}

/// A connection with or without TLS.
pub enum Stream {
    Tcp(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Stream {
    /// The protocol version and cipher suite, for the console.
    pub fn tls_summary(&self) -> Option<String> {
        let Stream::Tls(s) = self else { return None };
        let conn = s.get_ref().1;
        let version = match conn.protocol_version() {
            Some(rustls::ProtocolVersion::TLSv1_3) => "TLS 1.3".to_string(),
            Some(rustls::ProtocolVersion::TLSv1_2) => "TLS 1.2".to_string(),
            Some(v) => format!("{v:?}"),
            None => "TLS".to_string(),
        };
        let cipher = conn
            .negotiated_cipher_suite()
            .map(|c| format!("{:?}", c.suite()))
            .unwrap_or_default();
        Some(format!("{version}, {cipher}"))
    }

    /// Whether the handshake resumed an earlier session.
    pub fn tls_resumed(&self) -> bool {
        match self {
            Stream::Tls(s) => {
                s.get_ref().1.handshake_kind() == Some(rustls::HandshakeKind::Resumed)
            }
            Stream::Tcp(_) => false,
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// A server reply: its code and every line as received.
#[derive(Clone, Debug)]
pub struct Reply {
    pub code: u16,
    pub lines: Vec<String>,
}

impl Reply {
    pub fn class(&self) -> u16 {
        self.code / 100
    }

    pub fn is_ok(&self) -> bool {
        self.class() == 2
    }

    /// The message without the codes, lines joined with spaces.
    pub fn text(&self) -> String {
        let code = self.code.to_string();
        self.lines
            .iter()
            .map(|l| {
                l.strip_prefix(code.as_str())
                    .map(|rest| rest.strip_prefix(['-', ' ']).unwrap_or(rest))
                    .unwrap_or(l)
                    .trim()
            })
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The error this reply stands for, sorted by what the user can do
    /// about it. FTP's codes are coarse (550 covers both a missing file
    /// and a refused one), so the server's wording decides where it can.
    pub fn error(&self) -> Error {
        let text = self.text();
        match self.code {
            421 => Error::connection(if text.is_empty() {
                i18n("The server closed the connection.")
            } else {
                text
            }),
            // The data connection broke mid-transfer.
            426 => Error::connection(text),
            530 => Error::auth(text),
            450 | 550 | 553 => match classify(&text) {
                Some(kind) => Error::new(kind, text),
                None => Error::protocol(format!("{} {}", self.code, text)),
            },
            _ => Error::protocol(format!("{} {}", self.code, text)),
        }
    }
}

/// NotFound or Permission from a 550-style message, or None when the
/// message says neither.
fn classify(text: &str) -> Option<ErrorKind> {
    let t = text.to_lowercase();
    const MISSING: [&str; 7] = [
        "no such",
        "not found",
        "not exist",
        "doesn't exist",
        "does not exist",
        "cannot find",
        "can't find",
    ];
    const REFUSED: [&str; 6] = [
        "permission",
        "denied",
        "not allowed",
        "forbidden",
        "access",
        "not authorized",
    ];
    if MISSING.iter().any(|m| t.contains(m)) {
        Some(ErrorKind::NotFound)
    } else if REFUSED.iter().any(|m| t.contains(m)) {
        Some(ErrorKind::Permission)
    } else {
        None
    }
}

/// The first complete reply in `buf`, and how many bytes it took. Lines
/// that do not start with a code before the reply begins (some servers
/// print banners that way) are kept with the reply.
pub fn parse_reply(buf: &[u8]) -> Option<(Reply, usize)> {
    let mut pos = 0;
    let mut lines = Vec::new();
    let mut code: Option<&[u8]> = None;
    loop {
        let nl = buf[pos..].iter().position(|&b| b == b'\n')?;
        let raw = &buf[pos..pos + nl];
        let start = pos;
        pos += nl + 1;
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        lines.push(String::from_utf8_lossy(raw).into_owned());
        let has_code = raw.len() >= 3 && raw[..3].iter().all(u8::is_ascii_digit);
        // "123 text" or a bare "123" ends a reply; "123-" opens a
        // multi-line one that ends at the same code followed by a space.
        let is_last = has_code && raw.get(3).is_none_or(|&b| b == b' ');
        match code {
            None if has_code => {
                if is_last {
                    return Some((make_reply(&buf[start..start + 3], lines), pos));
                }
                if raw.get(3) == Some(&b'-') {
                    code = Some(&buf[start..start + 3]);
                }
            }
            Some(c) if is_last && &raw[..3] == c => {
                return Some((make_reply(c, lines), pos));
            }
            _ => {}
        }
    }
}

fn make_reply(code: &[u8], lines: Vec<String>) -> Reply {
    let code = std::str::from_utf8(code)
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    Reply { code, lines }
}

pub struct Control {
    stream: Option<Stream>,
    buf: Vec<u8>,
    pub console: Console,
    pub timeout: Duration,
    pub peer: SocketAddr,
    pub local: SocketAddr,
    /// Set once the connection has failed; every later command fails fast
    /// with a connection error so the session reconnects.
    broken: bool,
}

impl Control {
    pub async fn connect(
        host: &str,
        port: u16,
        timeout: Duration,
        console: Console,
    ) -> Result<Control> {
        let tcp = connect_tcp(host, port, timeout).await?;
        let _ = tcp.set_nodelay(true);
        let peer = tcp.peer_addr().map_err(Error::io)?;
        let local = tcp.local_addr().map_err(Error::io)?;
        Ok(Control {
            stream: Some(Stream::Tcp(tcp)),
            buf: Vec::new(),
            console,
            timeout,
            peer,
            local,
            broken: false,
        })
    }

    /// Wrap the connection in TLS (right away for implicit FTPS, after
    /// AUTH TLS for explicit).
    pub async fn start_tls(&mut self, ctx: &TlsCtx) -> Result<()> {
        let tcp = match self.stream.take() {
            Some(Stream::Tcp(tcp)) => tcp,
            other => {
                self.stream = other;
                return Ok(());
            }
        };
        match ctx.handshake(tcp, self.timeout).await {
            Ok(s) => {
                let stream = Stream::Tls(Box::new(s));
                if let Some(summary) = stream.tls_summary() {
                    self.console.info(i18n_f(
                        "Secure connection established: {details}",
                        &[("details", &summary)],
                    ));
                }
                self.stream = Some(stream);
                Ok(())
            }
            Err(e) => {
                self.broken = true;
                Err(e)
            }
        }
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    pub fn mark_broken(&mut self) {
        self.broken = true;
    }

    fn lost(&mut self, e: io::Error) -> Error {
        self.broken = true;
        Error::connection(i18n_f(
            "The connection was lost: {error}",
            &[("error", &e.to_string())],
        ))
    }

    /// Send a command, shown in the console as `shown` (to hide a password).
    pub async fn send_as(&mut self, cmd: &str, shown: &str) -> Result<()> {
        if self.broken {
            return Err(Error::connection(i18n("The connection was lost.")));
        }
        if cmd.contains(['\r', '\n']) {
            return Err(Error::protocol(i18n(
                "Names with line breaks cannot be used over FTP.",
            )));
        }
        self.console.sent(shown.to_string());
        let line = format!("{cmd}\r\n");
        let timeout = self.timeout;
        let Some(stream) = self.stream.as_mut() else {
            return Err(Error::connection(i18n("The connection was lost.")));
        };
        let write = async {
            stream.write_all(line.as_bytes()).await?;
            stream.flush().await
        };
        match tokio::time::timeout(timeout, write).await {
            Err(_) => {
                self.broken = true;
                Err(Error::connection(i18n(
                    "The server did not answer in time.",
                )))
            }
            Ok(Err(e)) => Err(self.lost(e)),
            Ok(Ok(())) => Ok(()),
        }
    }

    pub async fn send(&mut self, cmd: &str) -> Result<()> {
        self.send_as(cmd, cmd).await
    }

    /// The next reply. A 421 (the server is closing the connection) comes
    /// back as a connection error.
    pub async fn read_reply(&mut self) -> Result<Reply> {
        let deadline = Instant::now() + self.timeout;
        match self.read_reply_until(deadline).await? {
            Some(r) => Ok(r),
            None => {
                self.broken = true;
                Err(Error::connection(i18n(
                    "The server did not answer in time.",
                )))
            }
        }
    }

    /// The next reply, or None if none is complete by `deadline`. Bytes of
    /// a partial reply stay buffered, so a later read picks up from them.
    pub async fn read_reply_until(&mut self, deadline: Instant) -> Result<Option<Reply>> {
        if self.broken {
            return Err(Error::connection(i18n("The connection was lost.")));
        }
        loop {
            if let Some((reply, used)) = parse_reply(&self.buf) {
                self.buf.drain(..used);
                for line in &reply.lines {
                    self.console.received(line.clone());
                }
                if reply.code == 421 {
                    self.broken = true;
                    return Err(reply.error());
                }
                return Ok(Some(reply));
            }
            let Some(stream) = self.stream.as_mut() else {
                return Err(Error::connection(i18n("The connection was lost.")));
            };
            let mut chunk = [0u8; 4096];
            let n = match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
                Err(_) => return Ok(None),
                Ok(Err(e)) => return Err(self.lost(e)),
                Ok(Ok(n)) => n,
            };
            if n == 0 {
                self.broken = true;
                return Err(Error::connection(i18n("The server closed the connection.")));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// Send a command and read its reply, whatever it is.
    pub async fn cmd(&mut self, cmd: &str) -> Result<Reply> {
        self.send(cmd).await?;
        self.read_reply().await
    }

    /// Send a command and fail with the reply's error unless it is 2xx.
    pub async fn ok(&mut self, cmd: &str) -> Result<Reply> {
        let r = self.cmd(cmd).await?;
        if r.is_ok() {
            Ok(r)
        } else {
            Err(r.error())
        }
    }

    /// Close the connection, with a TLS close_notify when there is TLS.
    pub async fn shutdown(&mut self) {
        if let Some(mut s) = self.stream.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), s.shutdown()).await;
        }
        self.broken = true;
    }
}

/// A TCP connection to `host`, trying each address it resolves to.
pub async fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let fail = |e: String| {
        Error::connection(i18n_f(
            "Could not connect to {host}: {error}",
            &[("host", host), ("error", &e)],
        ))
    };
    match tokio::time::timeout(timeout, TcpStream::connect((host, port))).await {
        Err(_) => Err(fail(i18n("the server did not answer in time"))),
        Ok(Err(e)) => Err(fail(e.to_string())),
        Ok(Ok(s)) => Ok(s),
    }
}

/// The folder in a PWD reply: `257 "/a ""quoted"" dir" is current`.
pub fn parse_pwd(text: &str) -> Option<String> {
    let start = text.find('"')? + 1;
    let mut out = String::new();
    let mut chars = text[start..].chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if chars.peek() == Some(&'"') {
                chars.next();
                out.push('"');
            } else {
                return Some(out);
            }
        } else {
            out.push(c);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_and_multi_line_replies() {
        let (r, used) = parse_reply(b"220 Welcome\r\n331 next").unwrap();
        assert_eq!(r.code, 220);
        assert_eq!(r.text(), "Welcome");
        assert_eq!(used, 13);

        let buf = b"211-Features:\r\n MLST type*;size*;\r\n 211 not the end\r\n211-still not\r\n211 End\r\nrest";
        let (r, used) = parse_reply(buf).unwrap();
        assert_eq!(r.code, 211);
        assert_eq!(r.lines.len(), 5);
        assert_eq!(r.lines[1], " MLST type*;size*;");
        assert_eq!(&buf[used..], b"rest");

        // Incomplete replies wait for more bytes.
        assert!(parse_reply(b"220-Hello\r\n220 Wel").is_none());
        assert!(parse_reply(b"220 Hel").is_none());

        // A bare code, and bare LF line ends.
        let (r, _) = parse_reply(b"200\n").unwrap();
        assert_eq!(r.code, 200);
        assert_eq!(r.text(), "");

        // Invalid UTF-8 is replaced rather than refused.
        let (r, _) = parse_reply(b"550 caf\xe9\r\n").unwrap();
        assert_eq!(r.code, 550);
        assert!(r.text().starts_with("caf"));

        // A stray banner line before the reply is kept with it.
        let (r, _) = parse_reply(b"Hello there\r\n220 Ready\r\n").unwrap();
        assert_eq!(r.code, 220);
        assert_eq!(r.lines.len(), 2);
    }

    #[test]
    fn reply_errors_by_kind() {
        let r = |code, text: &str| Reply {
            code,
            lines: vec![format!("{code} {text}")],
        };
        assert_eq!(
            r(550, "No such file or directory.").error().kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            r(550, "Permission denied.").error().kind,
            ErrorKind::Permission
        );
        assert_eq!(
            r(550, "Directory not empty").error().kind,
            ErrorKind::Protocol
        );
        assert_eq!(r(530, "Login incorrect.").error().kind, ErrorKind::Auth);
        assert_eq!(r(421, "Bye").error().kind, ErrorKind::Connection);
        assert_eq!(r(426, "Aborted").error().kind, ErrorKind::Connection);
        let e = r(501, "Syntax error");
        assert_eq!(e.error().message, "501 Syntax error");
    }

    #[test]
    fn pwd_paths() {
        assert_eq!(
            parse_pwd("\"/home/me\" is the current directory").as_deref(),
            Some("/home/me")
        );
        assert_eq!(
            parse_pwd("\"/a \"\"b\"\" c\"").as_deref(),
            Some("/a \"b\" c")
        );
        assert_eq!(parse_pwd("no quotes"), None);
    }
}
