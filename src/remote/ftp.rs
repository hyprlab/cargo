//! FTP and FTPS (explicit with AUTH TLS, or implicit), written directly on
//! tokio and rustls so the console shows the real conversation with the
//! server.

mod control;
mod data;

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use self::control::{parse_pwd, Control, Reply, Stream, TlsCtx};
use self::data::Pending;
use super::{
    ftp_list, path, tls, AnyRead, AnyWrite, AuthMethod, Backend, Caps, ConnectSpec, Console, Entry,
    Error, ErrorKind, FtpMode, Progress, Prompter, Protocol, Result,
};
use crate::i18n::{i18n, i18n_f};

/// What FEAT said the server can do.
#[derive(Clone, Debug, Default)]
struct Features {
    mlst: bool,
    /// The MLST facts offered, and whether each is on.
    mlst_facts: Vec<(String, bool)>,
    utf8: bool,
    size: bool,
    mdtm: bool,
    rest_stream: bool,
    epsv: bool,
    mfmt: bool,
}

/// The MLST facts Cargo reads, asked for when the server offers them but
/// leaves them off (pyftpdlib does that with unix.mode, for one).
const WANTED_FACTS: [&str; 11] = [
    "type",
    "size",
    "modify",
    "perm",
    "unix.mode",
    "unix.owner",
    "unix.group",
    "unix.ownername",
    "unix.groupname",
    "unix.uid",
    "unix.gid",
];

impl Features {
    fn parse(reply: &Reply) -> Features {
        let mut f = Features::default();
        // The features are the indented lines between the first and last.
        for line in reply.lines.iter().filter(|l| l.starts_with(' ')) {
            let upper = line.trim().to_ascii_uppercase();
            let name = upper.split_whitespace().next().unwrap_or("");
            match name {
                "MLST" | "MLSD" => {
                    f.mlst = true;
                    if let Some((_, facts)) = line.trim().split_once(' ') {
                        f.mlst_facts = facts
                            .split(';')
                            .filter(|s| !s.is_empty())
                            .map(|s| {
                                (
                                    s.trim_end_matches('*').to_ascii_lowercase(),
                                    s.ends_with('*'),
                                )
                            })
                            .collect();
                    }
                }
                "UTF8" => f.utf8 = true,
                "SIZE" => f.size = true,
                "MDTM" => f.mdtm = true,
                "REST" if upper.contains("STREAM") => f.rest_stream = true,
                "EPSV" => f.epsv = true,
                "MFMT" => f.mfmt = true,
                _ => {}
            }
        }
        f
    }

    /// The `OPTS MLST` argument that turns on every wanted fact offered,
    /// or None when they are all on already.
    fn mlst_opts(&self) -> Option<String> {
        let offered: Vec<&(String, bool)> = self
            .mlst_facts
            .iter()
            .filter(|(name, _)| WANTED_FACTS.contains(&name.as_str()))
            .collect();
        if offered.iter().all(|(_, on)| *on) {
            return None;
        }
        Some(offered.iter().map(|(name, _)| format!("{name};")).collect())
    }
}

pub struct FtpBackend {
    ctl: Control,
    /// Set under FTPS: data connections are TLS too (PROT P).
    tls: Option<TlsCtx>,
    feat: Features,
    mode: FtpMode,
    /// Cleared once the server turns EPSV down.
    epsv: bool,
    /// Cleared once the server turns `LIST -a` down.
    list_a: bool,
    /// Where the server put us at sign-in. Kept because listing without
    /// MLSD changes the working folder.
    home: Option<String>,
}

/// How a guarded data operation ended without finishing.
enum Stop {
    Cancelled,
    TimedOut,
}

impl FtpBackend {
    pub async fn connect(
        spec: &ConnectSpec,
        console: Console,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let mut asked = false;
        loop {
            let tls = match spec.protocol() {
                Protocol::Ftps | Protocol::FtpsImplicit => {
                    Some(TlsCtx::new(&spec.host, spec.verify_tls)?)
                }
                _ => None,
            };
            let result = Self::open(spec, &console, prompter.as_ref(), tls.clone()).await;
            let Err(e) = result else { return result };
            // A certificate the system does not trust fails the handshake;
            // once the user accepts it, a fresh configuration pins it.
            let Some(rejected) = tls.as_ref().and_then(|t| t.tls.take_rejection()) else {
                return Err(e);
            };
            if asked || !tls::ask_to_trust(&spec.host, &rejected, prompter.as_ref(), &console).await
            {
                return Err(Error::new(
                    ErrorKind::Untrusted,
                    i18n("The server's certificate was not trusted."),
                ));
            }
            asked = true;
        }
    }

    async fn open(
        spec: &ConnectSpec,
        console: &Console,
        prompter: &dyn Prompter,
        tls: Option<TlsCtx>,
    ) -> Result<Self> {
        let mut ctl =
            Control::connect(&spec.host, spec.port(), spec.timeout(), console.clone()).await?;
        let implicit = spec.protocol() == Protocol::FtpsImplicit;
        if let (true, Some(ctx)) = (implicit, &tls) {
            ctl.start_tls(ctx).await?;
        }
        let mut greeting = ctl.read_reply().await?;
        // 120: "ready in a few minutes", followed by the real greeting.
        while greeting.code == 120 {
            greeting = ctl.read_reply().await?;
        }
        if !greeting.is_ok() {
            return Err(greeting.error());
        }

        if let (false, Some(ctx)) = (implicit, &tls) {
            let r = ctl.cmd("AUTH TLS").await?;
            if r.code != 234 {
                return Err(Error::protocol(i18n_f(
                    "The server does not offer FTPS: it answered AUTH TLS with “{reply}”.",
                    &[("reply", &format!("{} {}", r.code, r.text()))],
                )));
            }
            ctl.start_tls(ctx).await?;
        }

        login(&mut ctl, spec, prompter).await?;

        if tls.is_some() {
            // PBSZ is meaningless over TLS but required before PROT.
            ctl.cmd("PBSZ 0").await?;
            let r = ctl.cmd("PROT P").await?;
            if !r.is_ok() {
                return Err(Error::protocol(i18n_f(
                    "The server refused to encrypt file transfers: {reply}",
                    &[("reply", &r.text())],
                )));
            }
        }

        let r = ctl.cmd("FEAT").await?;
        // A server without FEAT is old enough that EPSV is worth a try; one
        // that lists its features and leaves EPSV out goes straight to PASV.
        let (feat, epsv) = if r.is_ok() {
            let f = Features::parse(&r);
            let epsv = f.epsv;
            (f, epsv)
        } else {
            (Features::default(), true)
        };
        if feat.utf8 {
            // Some servers only send UTF-8 names once asked; a refusal is harmless.
            ctl.cmd("OPTS UTF8 ON").await?;
        }
        if let Some(facts) = feat.mlst_opts() {
            ctl.cmd(&format!("OPTS MLST {facts}")).await?;
        }
        ctl.ok("TYPE I").await?;
        let r = ctl.cmd("PWD").await?;
        let home = r.is_ok().then(|| parse_pwd(&r.text())).flatten();

        Ok(FtpBackend {
            ctl,
            tls,
            feat,
            mode: spec.ftp_mode,
            epsv,
            list_a: true,
            home,
        })
    }

    async fn open_data(&mut self) -> Result<Pending> {
        match self.mode {
            FtpMode::Passive => data::passive(&mut self.ctl, &mut self.epsv).await,
            FtpMode::Active => data::active(&mut self.ctl).await,
        }
    }

    /// Set up a data connection and send `cmd` over the control connection
    /// (after REST when `rest` is set). Returns the data stream (None when
    /// the server finished without one) and whether a final reply is still
    /// to come.
    async fn start_transfer(
        &mut self,
        cmd: &str,
        rest: Option<u64>,
    ) -> Result<(Option<Stream>, bool)> {
        let pending = self.open_data().await?;
        if let Some(offset) = rest {
            let r = self.ctl.cmd(&format!("REST {offset}")).await?;
            if r.code != 350 {
                return Err(r.error());
            }
        }
        let r = self.ctl.cmd(cmd).await?;
        let final_pending = match r.class() {
            1 => true,
            2 => false,
            _ => return Err(r.error()),
        };
        // A completion without a preliminary reply means no data at all,
        // and in active mode the server will never connect.
        if !final_pending && matches!(pending, Pending::Active(_)) {
            return Ok((None, false));
        }
        match pending.open(self.tls.as_ref(), self.ctl.timeout).await {
            Ok(stream) => Ok((Some(stream), final_pending)),
            Err(e) => Err(self.data_lost(e)),
        }
    }

    /// A data connection that failed mid-transfer leaves the server's
    /// final reply unread, possibly forever; rather than risk reading it as
    /// the answer to a later command, the control connection is given up
    /// and the session reconnects.
    fn data_lost(&mut self, e: Error) -> Error {
        self.ctl.mark_broken();
        e
    }

    async fn finish_transfer(&mut self, final_pending: bool) -> Result<()> {
        if final_pending {
            let r = self.ctl.read_reply().await?;
            if !r.is_ok() {
                return Err(r.error());
            }
        }
        Ok(())
    }

    /// Stop a transfer midway (cancelled, or the local file failed): close the data connection, send
    /// ABOR and read what the server has to say, so the control connection
    /// stays in step for the next command.
    async fn abort(&mut self, stream: Stream, final_pending: bool) {
        drop(stream);
        if self.ctl.send("ABOR").await.is_err() {
            return;
        }
        let Ok(first) = self.ctl.read_reply().await else {
            return;
        };
        if final_pending {
            if first.class() != 2 {
                // 426 for the transfer, then the reply to ABOR itself.
                let _ = self.ctl.read_reply().await;
            } else {
                // The transfer's 226 may have beaten the ABOR, and then a
                // second reply (to ABOR) follows; many servers send just one.
                let _ = self
                    .ctl
                    .read_reply_until(Instant::now() + Duration::from_secs(2))
                    .await;
            }
        }
    }

    /// The whole output of a listing command.
    async fn fetch_listing(&mut self, cmd: &str) -> Result<String> {
        let (stream, final_pending) = self.start_transfer(cmd, None).await?;
        let mut bytes = Vec::new();
        if let Some(mut s) = stream {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = match guarded(s.read(&mut buf), None, self.ctl.timeout).await {
                    Err(_) => return Err(self.data_lost(timed_out())),
                    Ok(r) => data_read(r).map_err(|e| self.data_lost(e))?,
                };
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
        }
        self.finish_transfer(final_pending).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn list_with_list(&mut self, path: &str) -> Result<Vec<Entry>> {
        // LIST's argument is passed to ls by many servers, where spaces and
        // wildcards in it go wrong, so change to the folder and list it.
        self.ctl.ok(&format!("CWD {path}")).await?;
        let text = if self.list_a {
            match self.fetch_listing("LIST -a").await {
                Ok(t) => t,
                Err(e) if e.kind == ErrorKind::Connection => return Err(e),
                Err(_) => {
                    self.list_a = false;
                    self.fetch_listing("LIST").await?
                }
            }
        } else {
            self.fetch_listing("LIST").await?
        };
        Ok(ftp_list::parse_list(&text, chrono::Utc::now().timestamp()))
    }
}

async fn login(ctl: &mut Control, spec: &ConnectSpec, prompter: &dyn Prompter) -> Result<()> {
    let anonymous = spec.auth == AuthMethod::Anonymous || spec.user.is_empty();
    let user = if anonymous {
        "anonymous"
    } else {
        spec.user.as_str()
    };
    let r = ctl.cmd(&format!("USER {user}")).await?;
    match r.code {
        230 => return Ok(()),
        331 | 332 => {}
        530 => return Err(auth_error(&r)),
        _ => return Err(r.error()),
    }
    let password = if anonymous {
        "anonymous@".to_string()
    } else if let Some(s) = spec.secret.clone() {
        s
    } else {
        let prompt = i18n_f("Password for {user}", &[("user", user)]);
        prompter
            .ask_secret(&spec.host, &prompt)
            .await
            .ok_or_else(|| Error::auth(i18n("No password was given.")))?
    };
    ctl.send_as(&format!("PASS {password}"), "PASS ********")
        .await?;
    let r = ctl.read_reply().await?;
    match r.code {
        230 | 202 => Ok(()),
        332 => Err(Error::unsupported(i18n(
            "The server asks for an account (ACCT), which Cargo does not support.",
        ))),
        530 => Err(auth_error(&r)),
        _ => Err(r.error()),
    }
}

fn auth_error(r: &Reply) -> Error {
    Error::auth(i18n_f(
        "The server refused the user name or password: {reply}",
        &[("reply", &r.text())],
    ))
}

fn timed_out() -> Error {
    Error::connection(i18n("The server did not answer in time."))
}

/// A data connection read, where a TLS peer closing without close_notify
/// counts as the end: many servers do that, and the final reply says
/// whether the transfer was complete.
fn data_read(r: io::Result<usize>) -> Result<usize> {
    match r {
        Ok(n) => Ok(n),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
        Err(e) => Err(Error::io(e)),
    }
}

/// Run a data operation, giving up when the user cancels or when the
/// connection stays silent for `timeout`.
async fn guarded<T>(
    fut: impl Future<Output = io::Result<T>>,
    progress: Option<&Progress>,
    timeout: Duration,
) -> std::result::Result<io::Result<T>, Stop> {
    let deadline = Instant::now() + timeout;
    tokio::pin!(fut);
    loop {
        tokio::select! {
            r = &mut fut => return Ok(r),
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if progress.is_some_and(Progress::cancelled) {
                    return Err(Stop::Cancelled);
                }
                if Instant::now() >= deadline {
                    return Err(Stop::TimedOut);
                }
            }
        }
    }
}

#[async_trait]
impl Backend for FtpBackend {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            set_mtime: self.feat.mfmt,
            resume_download: self.feat.rest_stream,
            resume_upload: true,
            real_folders: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        if let Some(h) = &self.home {
            return Ok(h.clone());
        }
        let r = self.ctl.ok("PWD").await?;
        let home = parse_pwd(&r.text()).unwrap_or_else(|| "/".to_string());
        self.home = Some(home.clone());
        Ok(home)
    }

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let path = if path.is_empty() { "/" } else { path };
        if self.feat.mlst {
            let text = self.fetch_listing(&format!("MLSD {path}")).await?;
            Ok(ftp_list::parse_mlsd(&text))
        } else {
            self.list_with_list(path).await
        }
    }

    async fn stat(&mut self, path: &str) -> Result<Option<Entry>> {
        let path = path::normalize(path);
        if path == "/" {
            return Ok(Some(Entry {
                name: "/".to_string(),
                is_dir: true,
                ..Entry::default()
            }));
        }
        let name = path::name(&path).to_string();
        if self.feat.mlst {
            let r = self.ctl.cmd(&format!("MLST {path}")).await?;
            match r.class() {
                2 => {
                    if let Some(mut e) = ftp_list::parse_mlst_reply(&r.lines) {
                        e.name = name;
                        return Ok(Some(e));
                    }
                }
                // MLST advertised but not implemented: fall back to a listing.
                5 if matches!(r.code, 500 | 502 | 504) => self.feat.mlst = false,
                _ => {
                    let e = r.error();
                    return match e.kind {
                        ErrorKind::Permission | ErrorKind::Connection | ErrorKind::Auth => Err(e),
                        _ => Ok(None),
                    };
                }
            }
        }
        let mut entry = match self.list(&path::parent(&path)).await {
            Ok(list) => match list.into_iter().find(|e| e.name == name) {
                Some(e) => e,
                None => return Ok(None),
            },
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        // LIST dates have no seconds (and old ones no time at all), which
        // is too coarse to compare files by; MDTM is exact.
        if !entry.is_dir && self.feat.mdtm {
            let r = self.ctl.cmd(&format!("MDTM {path}")).await?;
            if r.code == 213 {
                if let Some(t) = ftp_list::parse_mlsd_time(&r.text()) {
                    entry.modified = Some(t);
                }
            }
        }
        if !entry.is_dir && entry.size.is_none() && self.feat.size {
            let r = self.ctl.cmd(&format!("SIZE {path}")).await?;
            if r.code == 213 {
                entry.size = r.text().parse().ok();
            }
        }
        Ok(Some(entry))
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        self.ctl.ok(&format!("MKD {path}")).await.map(drop)
    }

    async fn remove_file(&mut self, path: &str) -> Result<()> {
        self.ctl.ok(&format!("DELE {path}")).await.map(drop)
    }

    async fn remove_dir(&mut self, path: &str) -> Result<()> {
        self.ctl.ok(&format!("RMD {path}")).await.map(drop)
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let r = self.ctl.cmd(&format!("RNFR {from}")).await?;
        if r.code != 350 {
            return Err(r.error());
        }
        self.ctl.ok(&format!("RNTO {to}")).await.map(drop)
    }

    async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        self.ctl
            .ok(&format!("SITE CHMOD {:03o} {path}", mode & 0o7777))
            .await
            .map(drop)
    }

    async fn set_mtime(&mut self, path: &str, mtime: i64) -> Result<()> {
        if !self.feat.mfmt {
            return Ok(());
        }
        let Some(t) = chrono::DateTime::from_timestamp(mtime, 0) else {
            return Ok(());
        };
        let stamp = t.format("%Y%m%d%H%M%S");
        self.ctl.ok(&format!("MFMT {stamp} {path}")).await.map(drop)
    }

    async fn download(
        &mut self,
        path: &str,
        offset: u64,
        out: AnyWrite<'_>,
        progress: &Progress,
    ) -> Result<()> {
        if offset > 0 && !self.feat.rest_stream {
            return Err(Error::unsupported(i18n(
                "This server cannot resume downloads (it does not support REST STREAM).",
            )));
        }
        let rest = (offset > 0).then_some(offset);
        let (stream, final_pending) = self.start_transfer(&format!("RETR {path}"), rest).await?;
        let Some(mut stream) = stream else {
            return self.finish_transfer(final_pending).await;
        };
        let mut buf = vec![0u8; 128 * 1024];
        loop {
            if progress.cancelled() {
                self.abort(stream, final_pending).await;
                return Err(Error::cancelled());
            }
            let n = match guarded(stream.read(&mut buf), Some(progress), self.ctl.timeout).await {
                Err(Stop::Cancelled) => continue,
                Err(Stop::TimedOut) => return Err(self.data_lost(timed_out())),
                Ok(r) => data_read(r).map_err(|e| self.data_lost(e))?,
            };
            if n == 0 {
                break;
            }
            if let Err(e) = out.write_all(&buf[..n]).await {
                // The local disk failed (full, say): stop the server too.
                self.abort(stream, final_pending).await;
                return Err(Error::local(e));
            }
            progress.add(n as u64);
        }
        drop(stream);
        self.finish_transfer(final_pending).await?;
        out.flush().await.map_err(Error::local)
    }

    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        input: AnyRead<'_>,
        _size: u64,
        progress: &Progress,
    ) -> Result<()> {
        let cmd = if offset > 0 { "APPE" } else { "STOR" };
        let (stream, final_pending) = self.start_transfer(&format!("{cmd} {path}"), None).await?;
        let Some(mut stream) = stream else {
            return self.finish_transfer(final_pending).await;
        };
        let mut buf = vec![0u8; 128 * 1024];
        loop {
            if progress.cancelled() {
                self.abort(stream, final_pending).await;
                return Err(Error::cancelled());
            }
            let n = match input.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    self.abort(stream, final_pending).await;
                    return Err(Error::local(e));
                }
            };
            if n == 0 {
                break;
            }
            match guarded(
                stream.write_all(&buf[..n]),
                Some(progress),
                self.ctl.timeout,
            )
            .await
            {
                Err(Stop::Cancelled) => continue,
                Err(Stop::TimedOut) => return Err(self.data_lost(timed_out())),
                Ok(r) => r.map_err(|e| self.data_lost(Error::io(e)))?,
            }
            progress.add(n as u64);
        }
        // The TLS close_notify (sent by shutdown) is how a server tells a
        // complete upload from a cut one; without it some refuse the file.
        match guarded(stream.shutdown(), None, self.ctl.timeout).await {
            Err(_) => return Err(self.data_lost(timed_out())),
            Ok(r) => r.map_err(|e| self.data_lost(Error::io(e)))?,
        }
        // Wait for the server to close its side before closing ours. Closing
        // a socket with unread bytes in it (TLS 1.3 session tickets, the
        // server's close_notify) sends a reset, and a reset makes the
        // server's kernel throw away data its application has not read yet:
        // the file would be cut short while the server still reports 226.
        let mut sink = [0u8; 4096];
        loop {
            match guarded(stream.read(&mut sink), None, self.ctl.timeout).await {
                Ok(Ok(n)) if n > 0 => continue,
                _ => break,
            }
        }
        drop(stream);
        self.finish_transfer(final_pending).await
    }

    async fn keepalive(&mut self) -> Result<()> {
        self.ctl.ok("NOOP").await.map(drop)
    }

    async fn disconnect(&mut self) {
        if !self.ctl.is_broken() && self.ctl.send("QUIT").await.is_ok() {
            let _ = self
                .ctl
                .read_reply_until(Instant::now() + Duration::from_secs(2))
                .await;
        }
        self.ctl.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_from_feat() {
        let r = Reply {
            code: 211,
            lines: [
                "211-Features supported:",
                " EPRT",
                " EPSV",
                " MDTM",
                " MFMT",
                " MLST type*;perm*;size*;modify*;unix.mode*;",
                " REST STREAM",
                " SIZE",
                " TVFS",
                " UTF8",
                "211 End FEAT.",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        };
        let f = Features::parse(&r);
        assert!(f.mlst && f.utf8 && f.size && f.mdtm && f.rest_stream && f.epsv && f.mfmt);
        let f = Features::parse(&Reply {
            code: 211,
            lines: vec![
                "211-x".into(),
                " REST".into(),
                " SIZE".into(),
                "211 End".into(),
            ],
        });
        assert!(!f.rest_stream && f.size && !f.mlst);
    }
}
