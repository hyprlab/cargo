//! The protocols Cargo speaks, behind one trait.
//!
//! Every backend (FTP and FTPS, SFTP, WebDAV, S3, and the local disk the left
//! pane shows) implements [`Backend`], so the panes, the transfer queue and
//! Synchronize never ask which protocol they are talking to. Paths are always
//! absolute and `/`-separated; each backend maps them onto its own addressing
//! (an S3 path's first component is the bucket, a WebDAV path is appended to
//! the site's base URL).
//!
//! Backends report every command they send and every reply they get to the
//! [`Console`]; that transcript is what the console panel shows.

pub mod ftp;
pub mod ftp_list;
pub mod local;
pub mod path;
pub mod s3;
pub mod s3_sign;
pub mod sftp;
pub mod tls;
pub mod webdav;
pub mod webdav_xml;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use crate::console::Console;

/// What a protocol is reached with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    Ftp,
    /// FTP upgraded with AUTH TLS on the usual port.
    Ftps,
    /// FTP inside TLS from the first byte, usually on port 990.
    FtpsImplicit,
    Sftp,
    WebDav,
    WebDavs,
    S3,
}

impl Protocol {
    pub const ALL: [Protocol; 7] = [
        Protocol::Sftp,
        Protocol::Ftp,
        Protocol::Ftps,
        Protocol::FtpsImplicit,
        Protocol::WebDavs,
        Protocol::WebDav,
        Protocol::S3,
    ];

    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ftp | Protocol::Ftps => 21,
            Protocol::FtpsImplicit => 990,
            Protocol::Sftp => 22,
            Protocol::WebDav => 80,
            Protocol::WebDavs | Protocol::S3 => 443,
        }
    }

    /// The short name shown in lists and the console.
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Ftp => "FTP",
            Protocol::Ftps => "FTPS",
            Protocol::FtpsImplicit => "FTPS (Implicit)",
            Protocol::Sftp => "SFTP",
            Protocol::WebDav => "WebDAV",
            Protocol::WebDavs => "WebDAV (HTTPS)",
            Protocol::S3 => "Amazon S3",
        }
    }

    pub fn is_secure(self) -> bool {
        !matches!(self, Protocol::Ftp | Protocol::WebDav)
    }

    pub fn is_ftp(self) -> bool {
        matches!(self, Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit)
    }
}

/// How the user signs in.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMethod {
    /// A password (or, for S3, a secret access key) from the keyring.
    #[default]
    Password,
    /// An SSH private key file, with its passphrase in the keyring if it has one.
    KeyFile,
    /// Whatever keys the running SSH agent holds.
    Agent,
    /// FTP's anonymous login.
    Anonymous,
}

/// FTP's data connection mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FtpMode {
    #[default]
    Passive,
    Active,
}

/// Everything a backend needs to connect, with the secret already read
/// from the keyring.
#[derive(Clone, Debug, Default)]
pub struct ConnectSpec {
    pub protocol: Option<Protocol>,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
    /// The password, the key's passphrase, or the S3 secret key.
    pub secret: Option<String>,
    pub key_path: Option<String>,
    pub ftp_mode: FtpMode,
    /// WebDAV: the path on the server the site starts at ("/remote.php/dav/files/me").
    pub base_path: String,
    /// S3: the region signed for; empty means "us-east-1".
    pub region: String,
    /// S3: put the bucket in the path rather than the host name. Most
    /// S3-compatible services other than AWS want this.
    pub path_style: bool,
    /// Seconds before a connect or a command is given up on.
    pub timeout_secs: u64,
    /// Refuse a TLS certificate the system does not trust unless the user
    /// has accepted it before.
    pub verify_tls: bool,
}

impl ConnectSpec {
    pub fn protocol(&self) -> Protocol {
        self.protocol.unwrap_or(Protocol::Sftp)
    }

    pub fn port(&self) -> u16 {
        if self.port == 0 {
            self.protocol().default_port()
        } else {
            self.port
        }
    }

    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.timeout_secs.clamp(5, 600))
    }
}

/// One file or folder in a listing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: Option<u64>,
    /// Seconds since the Unix epoch, UTC.
    pub modified: Option<i64>,
    /// Unix mode bits, permissions only (0o7777).
    pub permissions: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub link_target: Option<String>,
}

impl Entry {
    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

/// What a backend can do, so the UI only offers what will work.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    pub chmod: bool,
    pub set_mtime: bool,
    pub resume_download: bool,
    pub resume_upload: bool,
    /// Folders exist on their own (not on S3, where a folder is a key prefix).
    pub real_folders: bool,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            chmod: false,
            set_mtime: false,
            resume_download: true,
            resume_upload: false,
            real_folders: true,
        }
    }
}

/// What went wrong, sorted by what the user can do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The network: refused, reset, timed out, closed. Worth reconnecting.
    Connection,
    /// The server turned down the credentials.
    Auth,
    /// The SSH server refused the key but takes a password: signing in
    /// once with the password can install the key (`ssh-copy-id`).
    KeyRefused,
    NotFound,
    Permission,
    /// The user declined a host key or a certificate.
    Untrusted,
    /// The server said no, or said something unexpected.
    Protocol,
    /// The protocol has no such operation.
    Unsupported,
    Cancelled,
    /// The local disk.
    Local,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error {
            kind,
            message: message.into(),
        }
    }
    pub fn connection(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Connection, m)
    }
    pub fn protocol(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, m)
    }
    pub fn auth(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Auth, m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, m)
    }
    pub fn unsupported(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, m)
    }
    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, crate::i18n::i18n("Cancelled"))
    }
    pub fn local(e: std::io::Error) -> Self {
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::Permission,
            _ => ErrorKind::Local,
        };
        Self::new(kind, e.to_string())
    }
    /// A network-side I/O error.
    pub fn io(e: std::io::Error) -> Self {
        Self::new(ErrorKind::Connection, e.to_string())
    }
    pub fn is_connection(&self) -> bool {
        self.kind == ErrorKind::Connection
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// A transfer's running count of bytes moved, and its cancel switch. The
/// backend adds to `bytes` as data goes through and gives up with
/// [`Error::cancelled`] once `cancel` is set.
#[derive(Clone, Default)]
pub struct Progress {
    pub bytes: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
}

impl Progress {
    pub fn add(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    }
}

/// Questions a backend has to put to the user while connecting.
#[async_trait]
pub trait Prompter: Send + Sync {
    /// An SSH host key not seen before (`changed` false), or different from
    /// the one remembered (`changed` true). True to trust it and remember it.
    async fn confirm_host_key(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
        changed: bool,
    ) -> bool;

    /// A TLS certificate the system does not trust. True to trust it and
    /// remember it for this host.
    async fn confirm_certificate(&self, host: &str, fingerprint: &str, reason: &str) -> bool;

    /// A keyboard-interactive prompt, or a passphrase that was not saved.
    /// None when the user cancels.
    async fn ask_secret(&self, host: &str, prompt: &str) -> Option<String>;
}

pub type AnyRead<'a> = &'a mut (dyn AsyncRead + Unpin + Send);
pub type AnyWrite<'a> = &'a mut (dyn AsyncWrite + Unpin + Send);

/// One open connection to a server.
#[async_trait]
pub trait Backend: Send {
    fn caps(&self) -> Caps;

    /// Where the server put us when we signed in, or "/".
    async fn home(&mut self) -> Result<String>;

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>>;

    /// The entry at `path`, or None when nothing is there.
    async fn stat(&mut self, path: &str) -> Result<Option<Entry>>;

    async fn mkdir(&mut self, path: &str) -> Result<()>;

    async fn remove_file(&mut self, path: &str) -> Result<()>;

    /// Remove an empty folder.
    async fn remove_dir(&mut self, path: &str) -> Result<()>;

    async fn rename(&mut self, from: &str, to: &str) -> Result<()>;

    async fn chmod(&mut self, _path: &str, _mode: u32) -> Result<()> {
        Err(Error::unsupported(crate::i18n::i18n(
            "This server does not support changing permissions.",
        )))
    }

    /// Set a file's modification time (seconds since the epoch, UTC).
    async fn set_mtime(&mut self, _path: &str, _mtime: i64) -> Result<()> {
        Ok(())
    }

    /// Copy the file at `path`, from byte `offset` on, into `out`.
    async fn download(
        &mut self,
        path: &str,
        offset: u64,
        out: AnyWrite<'_>,
        progress: &Progress,
    ) -> Result<()>;

    /// Write `input` to the file at `path`. With an `offset` above zero the
    /// file is appended to from there (a resumed upload); `size` is how many
    /// bytes `input` holds.
    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        input: AnyRead<'_>,
        size: u64,
        progress: &Progress,
    ) -> Result<()>;

    /// Keep an idle connection open.
    async fn keepalive(&mut self) -> Result<()> {
        Ok(())
    }

    async fn disconnect(&mut self);
}

/// Open a connection for `spec`.
pub async fn connect(
    spec: &ConnectSpec,
    console: Console,
    prompter: Arc<dyn Prompter>,
) -> Result<Box<dyn Backend>> {
    console.info(crate::i18n::i18n_f(
        "Connecting to {host} on port {port} ({protocol})",
        &[
            ("host", &spec.host),
            ("port", &spec.port().to_string()),
            ("protocol", spec.protocol().label()),
        ],
    ));
    let fut = async {
        let b: Box<dyn Backend> = match spec.protocol() {
            Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit => {
                Box::new(ftp::FtpBackend::connect(spec, console.clone(), prompter).await?)
            }
            Protocol::Sftp => {
                Box::new(sftp::SftpBackend::connect(spec, console.clone(), prompter).await?)
            }
            Protocol::WebDav | Protocol::WebDavs => {
                Box::new(webdav::WebDavBackend::connect(spec, console.clone(), prompter).await?)
            }
            Protocol::S3 => Box::new(s3::S3Backend::connect(spec, console.clone(), prompter).await?),
        };
        Ok::<_, Error>(b)
    };
    // No timeout around the whole handshake: it can include a question to
    // the user, which must not be cut short. Backends time out their own
    // network reads.
    let result = fut.await;
    match &result {
        Ok(_) => console.info(crate::i18n::i18n("Connected")),
        Err(e) => console.error(e.message.clone()),
    }
    result
}

/// Copy `input` into `out`, counting into `progress` and stopping when it
/// is cancelled. Returns the number of bytes copied.
pub async fn copy_counted(
    input: &mut (dyn AsyncRead + Unpin + Send),
    out: &mut (dyn AsyncWrite + Unpin + Send),
    progress: &Progress,
) -> Result<u64> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        progress.check()?;
        let n = input.read(&mut buf).await.map_err(Error::io)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).await.map_err(Error::io)?;
        total += n as u64;
        progress.add(n as u64);
    }
    out.flush().await.map_err(Error::io)?;
    Ok(total)
}

/// Remove a file or a whole folder tree.
pub async fn remove_recursive(b: &mut dyn Backend, path: &str, is_dir: bool) -> Result<()> {
    if !is_dir {
        return b.remove_file(path).await;
    }
    let entries = b.list(path).await?;
    for e in entries {
        let child = path::join(path, &e.name);
        if e.is_dir && !e.is_link {
            Box::pin(remove_recursive(b, &child, true)).await?;
        } else {
            b.remove_file(&child).await?;
        }
    }
    b.remove_dir(path).await
}
