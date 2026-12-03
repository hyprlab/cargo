//! The SSH connection under SFTP: the TCP connect, the handshake with its
//! host key check, and signing in.

use std::borrow::Cow;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::{
    Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
};
use russh::{MethodKind, MethodSet, Preferred, SshId};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::known_hosts::{self, Verdict};
use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::remote::{AuthMethod, ConnectSpec, Console, Error, ErrorKind, Prompter, Result};

const CLIENT_ID: &str = concat!("SSH-2.0-CargoFTP_", env!("CARGO_PKG_VERSION"));

/// The handshake's timeout clock. It stands still while the user is looking
/// at a host key question, which must not be cut short.
struct Clock(Mutex<(bool, Instant)>);

impl Clock {
    fn new() -> Self {
        Clock(Mutex::new((false, Instant::now())))
    }

    fn pause(&self) {
        if let Ok(mut g) = self.0.lock() {
            g.0 = true;
        }
    }

    fn resume(&self) {
        if let Ok(mut g) = self.0.lock() {
            *g = (false, Instant::now());
        }
    }

    fn expired(&self, limit: Duration) -> bool {
        self.0
            .lock()
            .map(|g| !g.0 && g.1.elapsed() >= limit)
            .unwrap_or(false)
    }
}

/// Run `fut` until it finishes or `clock` runs past `limit`.
async fn within<F: Future>(clock: &Clock, limit: Duration, fut: F) -> Option<F::Output> {
    tokio::pin!(fut);
    loop {
        tokio::select! {
            out = &mut fut => return Some(out),
            _ = tokio::time::sleep(Duration::from_millis(250)) => {
                if clock.expired(limit) {
                    return None;
                }
            }
        }
    }
}

/// The russh client callbacks: host key trust and the transcript.
pub struct Client {
    host: String,
    port: u16,
    console: Console,
    prompter: Arc<dyn Prompter>,
    clock: Arc<Clock>,
    refused: Arc<AtomicBool>,
    kex_logged: bool,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        let algorithm = key.algorithm().as_str().to_string();
        let fingerprint = known_hosts::fingerprint(&key);
        self.console.info(i18n_f(
            "Host key: {algorithm} {fingerprint}",
            &[("algorithm", &algorithm), ("fingerprint", &fingerprint)],
        ));
        let recorded = known_hosts::recorded_keys(&self.host, self.port, &known_hosts::files());
        let verdict = known_hosts::verdict(&key, &recorded);
        match verdict {
            Verdict::Known => {
                self.console.info(i18n("The host key matches the one on record."));
                return Ok(true);
            }
            Verdict::Unknown => self.console.info(i18n("This host key has not been seen before.")),
            Verdict::Changed => self.console.error(i18n(
                "The host key is different from the one on record. The server may have been reinstalled, or someone may be intercepting the connection.",
            )),
        }
        self.clock.pause();
        let trusted = self
            .prompter
            .confirm_host_key(
                &self.host,
                self.port,
                &algorithm,
                &fingerprint,
                verdict == Verdict::Changed,
            )
            .await;
        self.clock.resume();
        if !trusted {
            self.refused.store(true, Ordering::SeqCst);
            self.console.error(i18n("Host key refused"));
            return Ok(false);
        }
        let file = known_hosts::app_file();
        match known_hosts::remember(&file, &self.host, self.port, &key) {
            Ok(()) => self.console.info(i18n_f(
                "Host key trusted and saved to {file}",
                &[("file", &file.display().to_string())],
            )),
            Err(e) => self.console.error(i18n_f(
                "The host key is trusted for now but could not be saved: {error}",
                &[("error", &e.to_string())],
            )),
        }
        Ok(true)
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        // Rekeys land here too; the transcript only needs the first.
        if self.kex_logged {
            return Ok(());
        }
        self.kex_logged = true;
        let compression = match names.client_compression {
            russh::compression::Compression::None => "none",
            russh::compression::Compression::Zlib => "zlib",
            russh::compression::Compression::ZlibOpenSSH => "zlib@openssh.com",
        };
        let cipher = names.cipher.as_ref();
        let mac = names.client_mac.as_ref();
        let algorithms = [
            ("kex", names.kex.as_ref()),
            ("key", names.key.as_str()),
            ("cipher", cipher),
            ("mac", mac),
            ("compression", compression),
        ];
        // AEAD ciphers carry their own integrity check; the MAC russh reports
        // alongside one is not used.
        let aead = cipher.contains("poly1305") || cipher.contains("gcm");
        let line = if aead || mac == "none" {
            i18n_f(
                "Key exchange {kex}, host key {key}, cipher {cipher}, compression {compression}",
                &algorithms,
            )
        } else {
            i18n_f(
                "Key exchange {kex}, host key {key}, cipher {cipher}, MAC {mac}, compression {compression}",
                &algorithms,
            )
        };
        self.console.info(line);
        Ok(())
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        for line in banner.lines() {
            self.console.received(line.to_string());
        }
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<Self::Error>,
    ) -> std::result::Result<(), Self::Error> {
        match reason {
            client::DisconnectReason::ReceivedDisconnect(info) => {
                let text = if info.message.trim().is_empty() {
                    format!("{:?}", info.reason_code)
                } else {
                    info.message.trim().to_string()
                };
                self.console.received(i18n_f(
                    "Server disconnected: {reason}",
                    &[("reason", &text)],
                ));
                Ok(())
            }
            client::DisconnectReason::Error(e) => Err(e),
        }
    }
}

/// The TCP stream, noting the server's identification line (and any lines
/// it sends before it) in the transcript as it goes by. russh reads the
/// line but does not hand it out until the handshake is over, and a
/// refused handshake is exactly when the server's version is worth seeing.
struct Sniff<S> {
    inner: S,
    console: Console,
    seen: Vec<u8>,
    done: bool,
}

impl<S> Sniff<S> {
    fn note(&mut self, bytes: &[u8]) {
        self.seen.extend_from_slice(bytes);
        while let Some(i) = self.seen.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.seen.drain(..=i).collect();
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            let is_id = text.starts_with("SSH-");
            if !text.is_empty() {
                self.console.received(text);
            }
            if is_id {
                self.done = true;
                self.seen = Vec::new();
                return;
            }
        }
        if self.seen.len() > 8192 {
            self.done = true;
            self.seen = Vec::new();
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Sniff<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let r = Pin::new(&mut this.inner).poll_read(cx, buf);
        if !this.done {
            if let Poll::Ready(Ok(())) = &r {
                let fresh = buf.filled()[before..].to_vec();
                this.note(&fresh);
            }
        }
        r
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Sniff<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

fn config(known: &[PublicKey]) -> client::Config {
    // Offer first the host key types already on record, as OpenSSH does,
    // so a server with several keys presents the one we can check rather
    // than one that would look unknown.
    let mut keys: Vec<Algorithm> = Preferred::DEFAULT.key.to_vec();
    keys.sort_by_key(|a| {
        let on_record = known.iter().any(|k| {
            k.algorithm() == *a || (k.algorithm().is_rsa() && matches!(a, Algorithm::Rsa { .. }))
        });
        !on_record
    });
    client::Config {
        client_id: SshId::Standard(Cow::Borrowed(CLIENT_ID)),
        nodelay: true,
        // A dead link otherwise goes unnoticed until the next command times out.
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        // A wider window keeps more data in flight on long, fast links.
        window_size: 16 * 1024 * 1024,
        preferred: Preferred {
            key: Cow::Owned(keys),
            ..Preferred::DEFAULT
        },
        ..client::Config::default()
    }
}

/// Whether a russh error means the link itself is gone.
fn is_transport(e: &russh::Error) -> bool {
    matches!(
        e,
        russh::Error::IO(_)
            | russh::Error::Disconnect
            | russh::Error::HUP
            | russh::Error::ConnectionTimeout
            | russh::Error::KeepaliveTimeout
            | russh::Error::InactivityTimeout
            | russh::Error::SendError
            | russh::Error::Elapsed(_)
            | russh::Error::Join(_)
    )
}

pub fn ssh_error(e: russh::Error) -> Error {
    if is_transport(&e) {
        Error::connection(i18n_f(
            "The connection to the server was lost: {error}",
            &[("error", &e.to_string())],
        ))
    } else {
        Error::protocol(i18n_f("SSH error: {error}", &[("error", &e.to_string())]))
    }
}

fn no_answer() -> Error {
    Error::connection(i18n("The server stopped answering."))
}

/// A network step of the sign-in, under the command timeout.
async fn net<T>(
    limit: Duration,
    f: impl Future<Output = std::result::Result<T, russh::Error>>,
) -> Result<T> {
    match tokio::time::timeout(limit, f).await {
        Err(_) => Err(no_answer()),
        Ok(Err(e)) => Err(ssh_error(e)),
        Ok(Ok(v)) => Ok(v),
    }
}

/// Open the TCP connection and run the SSH handshake, checking the host key.
pub async fn connect(
    spec: &ConnectSpec,
    console: &Console,
    prompter: Arc<dyn Prompter>,
) -> Result<Handle<Client>> {
    let host = spec.host.trim().to_string();
    if host.is_empty() {
        return Err(Error::protocol(i18n("No server address is set.")));
    }
    let port = spec.port();
    let limit = spec.timeout();
    let tcp =
        match tokio::time::timeout(limit, tokio::net::TcpStream::connect((host.as_str(), port)))
            .await
        {
            Err(_) => {
                return Err(Error::connection(i18n_f(
                    "Could not reach {host}: the connection timed out.",
                    &[("host", &host)],
                )))
            }
            Ok(Err(e)) => {
                return Err(Error::connection(i18n_f(
                    "Could not connect to {host}: {error}",
                    &[("host", &host), ("error", &e.to_string())],
                )))
            }
            Ok(Ok(s)) => s,
        };
    if let Ok(addr) = tcp.peer_addr() {
        console.info(i18n_f(
            "Connected to {address}",
            &[("address", &addr.to_string())],
        ));
    }

    let known = known_hosts::recorded_keys(&host, port, &known_hosts::files());
    let clock = Arc::new(Clock::new());
    let refused = Arc::new(AtomicBool::new(false));
    let handler = Client {
        host: host.clone(),
        port,
        console: console.clone(),
        prompter,
        clock: clock.clone(),
        refused: refused.clone(),
        kex_logged: false,
    };
    let stream = Sniff {
        inner: tcp,
        console: console.clone(),
        seen: Vec::new(),
        done: false,
    };
    console.sent(CLIENT_ID);
    clock.resume();
    let handshake = client::connect_stream(Arc::new(config(&known)), stream, handler);
    match within(&clock, limit, handshake).await {
        None => Err(Error::connection(i18n_f(
            "{host} did not complete the SSH handshake in time.",
            &[("host", &host)],
        ))),
        Some(Err(_)) if refused.load(Ordering::SeqCst) => Err(Error::new(
            ErrorKind::Untrusted,
            i18n_f(
                "The host key of {host} was not trusted.",
                &[("host", &host)],
            ),
        )),
        Some(Err(e)) => Err(if is_transport(&e) {
            Error::connection(i18n_f(
                "The SSH handshake with {host} failed: {error}",
                &[("host", &host), ("error", &e.to_string())],
            ))
        } else {
            Error::protocol(i18n_f(
                "The SSH handshake with {host} failed: {error}",
                &[("host", &host), ("error", &e.to_string())],
            ))
        }),
        Some(Ok(h)) => Ok(h),
    }
}

fn method_names(methods: &MethodSet) -> String {
    methods
        .iter()
        .map(<&str>::from)
        .collect::<Vec<_>>()
        .join(", ")
}

fn offers(methods: &MethodSet, kind: MethodKind) -> bool {
    // An empty set means the server did not say; try anyway.
    methods.is_empty() || methods.contains(&kind)
}

/// Sign in as `spec` says.
pub async fn authenticate(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
) -> Result<()> {
    let result = sign_in(handle, spec, console, prompter).await;
    match result {
        // A server that has had enough failed attempts hangs up; reconnecting
        // would only repeat them.
        Err(e) if e.kind == ErrorKind::Connection && handle.is_closed() => Err(Error::auth(i18n(
            "The server closed the connection during sign-in, perhaps after too many failed attempts.",
        ))),
        other => other,
    }
}

async fn sign_in(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
) -> Result<()> {
    if spec.auth == AuthMethod::Anonymous || spec.user.trim().is_empty() {
        return Err(Error::auth(i18n(
            "SFTP has no anonymous sign-in: set a user name, and a password or a key.",
        )));
    }
    let limit = spec.timeout();
    // "none" is the customary way to learn which methods the server takes.
    let methods = match net(limit, handle.authenticate_none(spec.user.as_str())).await? {
        AuthResult::Success => {
            console.info(i18n("Signed in without credentials"));
            return Ok(());
        }
        AuthResult::Failure {
            remaining_methods, ..
        } => remaining_methods,
    };
    if !methods.is_empty() {
        console.received(i18n_f(
            "The server accepts: {methods}",
            &[("methods", &method_names(&methods))],
        ));
    }
    match spec.auth {
        AuthMethod::Password => password(handle, spec, console, prompter, methods).await,
        AuthMethod::KeyFile => key_file(handle, spec, console, prompter, &methods).await,
        AuthMethod::Agent => agent(handle, spec, console, &methods).await,
        AuthMethod::Anonymous => unreachable!("handled above"),
    }
}

async fn password(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
    mut methods: MethodSet,
) -> Result<()> {
    let limit = spec.timeout();
    let user = spec.user.as_str();
    if !offers(&methods, MethodKind::Password) && !offers(&methods, MethodKind::KeyboardInteractive)
    {
        return Err(Error::auth(i18n_f(
            "The server does not accept passwords. It accepts: {methods}",
            &[("methods", &method_names(&methods))],
        )));
    }
    let secret = match spec.secret.clone() {
        Some(s) => s,
        None => prompter
            .ask_secret(
                &spec.host,
                &i18n_f("Password for {user}", &[("user", user)]),
            )
            .await
            .ok_or_else(|| Error::auth(i18n("No password was given.")))?,
    };
    if offers(&methods, MethodKind::Password) {
        console.info(i18n("Trying password authentication"));
        match net(limit, handle.authenticate_password(user, secret.as_str())).await? {
            AuthResult::Success => {
                console.info(i18n("Password accepted"));
                return Ok(());
            }
            AuthResult::Failure {
                remaining_methods, ..
            } => {
                console.info(i18n("Password refused"));
                methods = remaining_methods;
            }
        }
    }
    // Servers that check passwords through PAM often take them only as an
    // answer to a keyboard-interactive prompt.
    if offers(&methods, MethodKind::KeyboardInteractive)
        && keyboard_interactive(handle, spec, console, prompter, &secret).await?
    {
        return Ok(());
    }
    Err(Error::auth(i18n_f(
        "The server refused the password for {user}.",
        &[("user", user)],
    )))
}

async fn keyboard_interactive(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
    secret: &str,
) -> Result<bool> {
    let limit = spec.timeout();
    console.info(i18n("Trying keyboard-interactive authentication"));
    let mut reply = net(
        limit,
        handle.authenticate_keyboard_interactive_start(spec.user.as_str(), None),
    )
    .await?;
    let mut password_used = false;
    // A server can ask any number of rounds; a few covers a password plus a
    // second factor without looping forever on a confused one.
    for _ in 0..6 {
        match reply {
            KeyboardInteractiveAuthResponse::Success => {
                console.info(i18n("Keyboard-interactive authentication succeeded"));
                return Ok(true);
            }
            KeyboardInteractiveAuthResponse::Failure { .. } => {
                console.info(i18n("Keyboard-interactive authentication failed"));
                return Ok(false);
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                instructions,
                prompts,
                ..
            } => {
                if !instructions.trim().is_empty() {
                    console.received(instructions.trim().to_string());
                }
                let mut answers = Vec::with_capacity(prompts.len());
                for p in prompts {
                    console.received(p.prompt.trim().to_string());
                    if !password_used && p.prompt.to_lowercase().contains("password") {
                        password_used = true;
                        answers.push(secret.to_string());
                    } else {
                        match prompter.ask_secret(&spec.host, p.prompt.trim()).await {
                            Some(a) => answers.push(a),
                            None => return Err(Error::auth(i18n("Sign-in was cancelled."))),
                        }
                    }
                }
                reply = net(
                    limit,
                    handle.authenticate_keyboard_interactive_respond(answers),
                )
                .await?;
            }
        }
    }
    Ok(false)
}

/// The RSA signature hashes to try, best first. Other key types sign one way.
async fn rsa_hashes(
    handle: &Handle<Client>,
    is_rsa: bool,
    limit: Duration,
) -> Vec<Option<HashAlg>> {
    if !is_rsa {
        return vec![None];
    }
    match tokio::time::timeout(limit, handle.best_supported_rsa_hash()).await {
        Ok(Ok(Some(best))) => vec![best],
        // The server did not list its signature algorithms: try SHA-2 and
        // fall back on the old SHA-1 ssh-rsa.
        _ => vec![Some(HashAlg::Sha512), Some(HashAlg::Sha256), None],
    }
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => crate::paths::home().join(rest),
        None => std::path::PathBuf::from(path),
    }
}

/// Whether the key text needs a passphrase to be read.
fn is_encrypted(text: &str) -> bool {
    text.contains("ENCRYPTED")
        || text
            .lines()
            .any(|l| l.starts_with("Encryption:") && !l.trim_end().ends_with("none"))
        || matches!(
            russh::keys::decode_secret_key(text, None),
            Err(russh::keys::Error::KeyIsEncrypted)
        )
}

async fn decode(text: &str, passphrase: Option<String>) -> std::result::Result<PrivateKey, String> {
    let text = text.to_string();
    // Decrypting runs a deliberately slow key derivation.
    tokio::task::spawn_blocking(move || {
        russh::keys::decode_secret_key(&text, passphrase.as_deref()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn load_key(
    text: &str,
    shown: &str,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
) -> Result<PrivateKey> {
    if !is_encrypted(text) {
        return decode(text, None).await.map_err(|e| {
            Error::auth(i18n_f(
                "Could not read the key {path}: {error}",
                &[("path", shown), ("error", &e)],
            ))
        });
    }
    let ask = || async {
        prompter
            .ask_secret(
                &spec.host,
                &i18n_f("Passphrase for the key {path}", &[("path", shown)]),
            )
            .await
            .ok_or_else(|| Error::auth(i18n("No passphrase was given for the key.")))
    };
    let mut passphrase = match spec.secret.clone() {
        Some(p) if !p.is_empty() => p,
        _ => ask().await?,
    };
    for attempt in 0..4 {
        match decode(text, Some(passphrase.clone())).await {
            Ok(k) => return Ok(k),
            Err(e) if attempt == 3 => {
                tracing::debug!("key {shown} did not decrypt: {e}");
                return Err(Error::auth(i18n_f(
                    "Wrong passphrase for the key {path}.",
                    &[("path", shown)],
                )));
            }
            Err(_) => {
                console.error(i18n("Wrong passphrase for the key"));
                passphrase = ask().await?;
            }
        }
    }
    unreachable!("the last attempt returns")
}

async fn key_file(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &dyn Prompter,
    methods: &MethodSet,
) -> Result<()> {
    let limit = spec.timeout();
    let user = spec.user.as_str();
    let Some(shown) = spec
        .key_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return Err(Error::auth(i18n("No key file is set for this site.")));
    };
    if !offers(methods, MethodKind::PublicKey) {
        return Err(Error::auth(i18n_f(
            "The server does not accept keys. It accepts: {methods}",
            &[("methods", &method_names(methods))],
        )));
    }
    let text = tokio::fs::read_to_string(expand_home(shown))
        .await
        .map_err(|e| {
            Error::new(
                ErrorKind::Local,
                i18n_f(
                    "Could not read the key file {path}: {error}",
                    &[("path", shown), ("error", &e.to_string())],
                ),
            )
        })?;
    let key = Arc::new(load_key(&text, shown, spec, console, prompter).await?);
    console.info(i18n_f(
        "Trying the key {path} ({algorithm} {fingerprint})",
        &[
            ("path", shown),
            ("algorithm", key.algorithm().as_str()),
            ("fingerprint", &known_hosts::fingerprint(key.public_key())),
        ],
    ));
    for hash in rsa_hashes(handle, key.algorithm().is_rsa(), limit).await {
        let signing = PrivateKeyWithHashAlg::new(key.clone(), hash);
        if key.algorithm().is_rsa() {
            console.info(i18n_f(
                "Signing with {algorithm}",
                &[("algorithm", signing.algorithm().as_str())],
            ));
        }
        if let AuthResult::Success =
            net(limit, handle.authenticate_publickey(user, signing)).await?
        {
            console.info(i18n("Key accepted"));
            return Ok(());
        }
    }
    console.info(i18n("Key refused"));
    Err(Error::new(
        refused_kind(methods),
        i18n_f(
            "The server refused the key {path} for {user}.",
            &[("path", shown), ("user", user)],
        ),
    ))
}

/// A refused key the user can do something about here: the server also
/// takes a password, so the key can be installed with it.
fn refused_kind(methods: &MethodSet) -> ErrorKind {
    if offers(methods, MethodKind::Password) || offers(methods, MethodKind::KeyboardInteractive) {
        ErrorKind::KeyRefused
    } else {
        ErrorKind::Auth
    }
}

/// The public keys the site signs in with, in authorized_keys form
/// ("ssh-ed25519 AAAA... comment"): the key file's (from its .pub beside it,
/// or worked out from the private key), or every key the agent holds.
pub async fn public_keys(spec: &ConnectSpec, console: &Console, prompter: &dyn Prompter) -> Result<Vec<String>> {
    match spec.auth {
        AuthMethod::KeyFile => {
            let shown = spec.key_path.as_deref().map(str::trim).unwrap_or_default();
            let path = expand_home(shown);
            let mut pub_path = path.clone().into_os_string();
            pub_path.push(".pub");
            if let Ok(text) = tokio::fs::read_to_string(&pub_path).await {
                if let Some(line) = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')) {
                    return Ok(vec![line.to_string()]);
                }
            }
            let text = tokio::fs::read_to_string(&path).await.map_err(Error::local)?;
            let key = load_key(&text, shown, spec, console, prompter).await?;
            let line = key
                .public_key()
                .to_openssh()
                .map_err(|e| Error::new(ErrorKind::Local, e.to_string()))?;
            Ok(vec![line])
        }
        AuthMethod::Agent => {
            let Some(socket) = agent_socket() else {
                return Err(Error::auth(i18n("No SSH agent is running.")));
            };
            let mut agent = AgentClient::connect_uds(&socket)
                .await
                .map_err(|e| Error::auth(e.to_string()))?;
            let identities = agent.request_identities().await.map_err(|e| Error::auth(e.to_string()))?;
            let mut out = Vec::new();
            for identity in identities {
                // Certificates are signed for the server by someone else;
                // only plain keys go into authorized_keys.
                if let AgentIdentity::PublicKey { key, .. } = &identity {
                    let mut fields: Vec<String> = key
                        .to_openssh()
                        .map_err(|e| Error::new(ErrorKind::Local, e.to_string()))?
                        .split_whitespace()
                        .take(2)
                        .map(str::to_string)
                        .collect();
                    let comment = identity.comment().to_string();
                    if !comment.is_empty() {
                        fields.push(comment);
                    }
                    out.push(fields.join(" "));
                }
            }
            Ok(out)
        }
        _ => Ok(Vec::new()),
    }
}

/// Where the SSH agent listens: SSH_AUTH_SOCK, or else the sockets GNOME's
/// agents open, which an app started outside a login shell may not be told.
fn agent_socket() -> Option<std::path::PathBuf> {
    if let Some(sock) = std::env::var_os("SSH_AUTH_SOCK").filter(|s| !s.is_empty()) {
        return Some(sock.into());
    }
    let runtime = dirs::runtime_dir()?;
    ["gcr/ssh", "keyring/ssh"]
        .iter()
        .map(|p| runtime.join(p))
        .find(|p| p.exists())
}

async fn agent(
    handle: &mut Handle<Client>,
    spec: &ConnectSpec,
    console: &Console,
    methods: &MethodSet,
) -> Result<()> {
    let limit = spec.timeout();
    let user = spec.user.as_str();
    if !offers(methods, MethodKind::PublicKey) {
        return Err(Error::auth(i18n_f(
            "The server does not accept keys. It accepts: {methods}",
            &[("methods", &method_names(methods))],
        )));
    }
    let agent_error = |e: russh::keys::Error| {
        Error::auth(i18n_f(
            "Could not use the SSH agent: {error}",
            &[("error", &e.to_string())],
        ))
    };
    let Some(socket) = agent_socket() else {
        return Err(Error::auth(i18n("No SSH agent is running.")));
    };
    let mut agent = AgentClient::connect_uds(&socket)
        .await
        .map_err(agent_error)?;
    // OpenSSH agents only offer keys restricted to certain hosts once they
    // know which server this session is with.
    if let Some(binding) = handle.agent_session_binding().cloned() {
        if let Err(e) = agent.bind_session(&binding, false).await {
            tracing::debug!("agent session binding refused: {e}");
        }
    }
    let identities = agent.request_identities().await.map_err(agent_error)?;
    if identities.is_empty() {
        return Err(Error::auth(i18n("The SSH agent holds no keys.")));
    }
    let n = identities.len() as u32;
    console.info(ni18n_f(
        "The SSH agent holds {n} key",
        "The SSH agent holds {n} keys",
        n,
        &[("n", &n.to_string())],
    ));
    let mut rsa: Option<Vec<Option<HashAlg>>> = None;
    for identity in identities {
        let public = identity.public_key().into_owned();
        let comment = identity.comment().to_string();
        console.info(i18n_f(
            "Trying the agent key {comment} ({algorithm} {fingerprint})",
            &[
                ("comment", &comment),
                ("algorithm", public.algorithm().as_str()),
                ("fingerprint", &known_hosts::fingerprint(&public)),
            ],
        ));
        let hashes = if public.algorithm().is_rsa() {
            if rsa.is_none() {
                rsa = Some(rsa_hashes(handle, true, limit).await);
            }
            rsa.clone().unwrap_or_default()
        } else {
            vec![None]
        };
        let mut accepted = false;
        for hash in hashes {
            let attempt = match &identity {
                AgentIdentity::PublicKey { key, .. } => {
                    tokio::time::timeout(
                        limit,
                        handle.authenticate_publickey_with(user, key.clone(), hash, &mut agent),
                    )
                    .await
                }
                AgentIdentity::Certificate { certificate, .. } => {
                    tokio::time::timeout(
                        limit,
                        handle.authenticate_certificate_with(
                            user,
                            certificate.clone(),
                            hash,
                            &mut agent,
                        ),
                    )
                    .await
                }
            };
            match attempt {
                Err(_) => return Err(no_answer()),
                Ok(Ok(AuthResult::Success)) => {
                    accepted = true;
                    break;
                }
                Ok(Ok(AuthResult::Failure { .. })) => {}
                Ok(Err(russh::AgentAuthError::Send(_))) => {
                    return Err(ssh_error(russh::Error::SendError));
                }
                Ok(Err(e)) => {
                    console.error(i18n_f(
                        "The SSH agent could not sign: {error}",
                        &[("error", &e.to_string())],
                    ));
                    break;
                }
            }
        }
        if accepted {
            console.info(i18n("Key accepted"));
            return Ok(());
        }
        console.info(i18n("Key refused"));
    }
    Err(Error::new(
        refused_kind(methods),
        i18n_f("The server refused every key in the SSH agent for {user}.", &[("user", user)]),
    ))
}
