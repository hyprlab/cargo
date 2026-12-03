//! SFTP, over russh and russh-sftp.
//!
//! The SFTP layer uses russh-sftp's request-level session rather than its
//! file-like one: listings need the server's `longname` (the only place an
//! SFTP v3 server names owners and groups), errors keep their status codes,
//! and transfers keep many reads or writes in flight (see [`transfer`]).

pub mod install;
mod known_hosts;
mod ssh;
mod transfer;

pub use ssh::public_keys;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use russh::client::Handle;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::Limits;
use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};

use super::{
    path, AnyRead, AnyWrite, Backend, Caps, ConnectSpec, Console, Entry, Error, ErrorKind,
    Progress, Prompter, Result,
};
use crate::i18n::{i18n, i18n_f, ni18n_f};
use transfer::Fault;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;

/// Reads and writes without the server's limits extension: sizes every
/// SFTP server takes, as OpenSSH's own client does.
const DEFAULT_READ: u32 = 64 * 1024;
const DEFAULT_WRITE: u32 = 32 * 1024;

pub struct SftpBackend {
    ssh: Handle<ssh::Client>,
    sftp: RawSftpSession,
    console: Console,
    read_len: u32,
    write_len: u32,
    /// User and group names by (is_group, id), learned from listings, so a
    /// lone stat (which only carries ids) can still name them.
    names: HashMap<(bool, u32), String>,
}

impl SftpBackend {
    pub async fn connect(
        spec: &ConnectSpec,
        console: Console,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let mut ssh = ssh::connect(spec, &console, prompter.clone()).await?;
        ssh::authenticate(&mut ssh, spec, &console, prompter.as_ref()).await?;
        console.info(i18n_f("Signed in as {user}", &[("user", &spec.user)]));

        let limit = spec.timeout();
        let lost = |e: russh::Error| ssh::ssh_error(e);
        let channel = tokio::time::timeout(limit, ssh.channel_open_session())
            .await
            .map_err(|_| Error::connection(i18n("The server stopped answering.")))?
            .map_err(lost)?;
        tokio::time::timeout(limit, channel.request_subsystem(true, "sftp"))
            .await
            .map_err(|_| Error::connection(i18n("The server stopped answering.")))?
            .map_err(lost)?;
        let config = russh_sftp::client::Config {
            request_timeout_secs: limit.as_secs(),
            ..Default::default()
        };
        let mut sftp = RawSftpSession::new_with_config(channel.into_stream(), config);
        let version = sftp.init().await.map_err(|e| {
            Error::protocol(i18n_f(
                "The server did not start SFTP: {error}",
                &[("error", &e.to_string())],
            ))
        })?;
        let has = |name: &str| version.extensions.get(name).is_some_and(|v| v == "1");
        let mut read_len = DEFAULT_READ;
        let mut write_len = DEFAULT_WRITE;
        if has(russh_sftp::extensions::LIMITS) {
            match sftp.limits().await {
                Ok(l) => {
                    let limits = Limits::from(l);
                    read_len = limits.read_len.map_or(read_len, clamp_len);
                    write_len = limits.write_len.map_or(write_len, clamp_len);
                    sftp.set_limits(limits);
                }
                Err(e) => tracing::debug!("limits@openssh.com failed: {e}"),
            }
        }
        let mut extensions: Vec<&str> = version.extensions.keys().map(String::as_str).collect();
        extensions.sort_unstable();
        if !extensions.is_empty() {
            console.received(i18n_f(
                "Server extensions: {extensions}",
                &[("extensions", &extensions.join(", "))],
            ));
        }
        console.info(i18n_f(
            "SFTP session started (protocol version {version})",
            &[("version", &version.version.to_string())],
        ));
        Ok(SftpBackend {
            ssh,
            sftp,
            console,
            read_len,
            write_len,
            names: HashMap::new(),
        })
    }

    /// Turn a failed request into the app's error, noting it in the console.
    fn fail(&self, e: SftpError, path: &str) -> Error {
        let detail = match &e {
            SftpError::Status(s) if !s.error_message.trim().is_empty() => {
                s.error_message.trim().to_string()
            }
            SftpError::Status(s) => s.status_code.to_string(),
            other => other.to_string(),
        };
        let err = classify(&e, &detail, path, self.ssh.is_closed());
        // The server's own words when it gave any; russh-sftp's internal
        // ones ("sender dropped") mean nothing to a reader.
        self.console.error(match e {
            SftpError::Status(_) => detail,
            _ => err.message.clone(),
        });
        err
    }

    fn fault(&self, f: Fault, path: &str) -> Error {
        match f {
            Fault::Remote(e) => self.fail(e, path),
            Fault::Local(e) => {
                self.console.error(e.to_string());
                Error::local(e)
            }
            Fault::Cancelled => {
                self.console.info(i18n("Transfer cancelled"));
                Error::cancelled()
            }
        }
    }

    /// Close a file handle, giving a dead connection only a moment.
    async fn close(&self, handle: SftpHandle) -> std::result::Result<(), SftpError> {
        match tokio::time::timeout(Duration::from_secs(10), self.sftp.close(handle)).await {
            Ok(r) => r.map(|_| ()),
            Err(_) => Err(SftpError::Timeout),
        }
    }

    fn entry(&self, name: String, attrs: &FileAttributes) -> Entry {
        let mode = attrs.permissions;
        let kind = mode.map(|m| m & S_IFMT);
        let is_dir = kind == Some(S_IFDIR);
        let named = |group: bool, id: Option<u32>| {
            id.map(|id| {
                self.names
                    .get(&(group, id))
                    .cloned()
                    .unwrap_or_else(|| id.to_string())
            })
        };
        Entry {
            name,
            is_dir,
            is_link: kind == Some(S_IFLNK),
            size: if is_dir { None } else { attrs.size },
            modified: attrs.mtime.map(i64::from),
            permissions: mode.map(|m| m & 0o7777),
            owner: attrs.user.clone().or_else(|| named(false, attrs.uid)),
            group: attrs.group.clone().or_else(|| named(true, attrs.gid)),
            link_target: None,
        }
    }

    /// Fill in what a symlink points at, and whether that is a folder. A
    /// broken link stays a file.
    async fn follow(&self, full: &str, entry: &mut Entry) {
        if let Ok(name) = self.sftp.readlink(full).await {
            entry.link_target = name.files.first().map(|f| f.filename.clone());
        }
        if let Ok(target) = self.sftp.stat(full).await {
            let a = target.attrs;
            let is_dir = a.permissions.is_some_and(|m| m & S_IFMT == S_IFDIR);
            entry.is_dir = is_dir;
            entry.size = if is_dir { None } else { a.size };
            entry.modified = a.mtime.map(i64::from).or(entry.modified);
            entry.permissions = a.permissions.map(|m| m & 0o7777).or(entry.permissions);
        }
    }

    fn reply_ok(&self, status: russh_sftp::protocol::Status) {
        let text = status.error_message.trim();
        self.console.received(if text.is_empty() {
            "OK".to_string()
        } else {
            text.to_string()
        });
    }
}

/// A read or write size the server allows, within what fits a packet.
fn clamp_len(server: u64) -> u32 {
    server.clamp(1024, transfer::MAX_CHUNK as u64) as u32
}

fn classify(e: &SftpError, detail: &str, path: &str, closed: bool) -> Error {
    let lost = || Error::connection(i18n("The connection to the server was lost."));
    if closed {
        return lost();
    }
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => {
                Error::not_found(i18n_f("{path}: no such file or folder", &[("path", path)]))
            }
            StatusCode::PermissionDenied => Error::new(
                ErrorKind::Permission,
                i18n_f("{path}: permission denied", &[("path", path)]),
            ),
            StatusCode::NoConnection | StatusCode::ConnectionLost => lost(),
            StatusCode::OpUnsupported => {
                Error::unsupported(i18n("The server does not support this operation."))
            }
            _ => Error::protocol(i18n_f(
                "{path}: the server refused ({reason})",
                &[("path", path), ("reason", detail)],
            )),
        },
        SftpError::Timeout => Error::connection(i18n("The server stopped answering.")),
        // The request never got an answer: the channel or its reader is gone.
        SftpError::IO(_) | SftpError::UnexpectedBehavior(_) => lost(),
        SftpError::Limited(_) | SftpError::UnexpectedPacket => Error::protocol(i18n_f(
            "{path}: the server's reply made no sense ({reason})",
            &[("path", path), ("reason", detail)],
        )),
    }
}

/// Owner and group from an `ls -l` style longname:
/// `-rw-r--r--    1 jason    jason    1234 Dec  3 11:54 name`.
fn longname_owner(longname: &str) -> Option<(String, String)> {
    let mut fields = longname.split_whitespace();
    let mode = fields.next()?;
    let links = fields.next()?;
    let owner = fields.next()?;
    let group = fields.next()?;
    let looks_like_ls = mode.len() >= 10
        && mode.starts_with(['-', 'd', 'l', 'c', 'b', 'p', 's'])
        && links.chars().all(|c| c.is_ascii_digit());
    looks_like_ls.then(|| (owner.to_string(), group.to_string()))
}

fn plural_items(n: usize) -> String {
    let n32 = n.min(u32::MAX as usize) as u32;
    ni18n_f("{n} item", "{n} items", n32, &[("n", &n.to_string())])
}

fn rate(bytes: u64, since: Instant) -> String {
    let secs = since.elapsed().as_secs_f64().max(0.001);
    i18n_f(
        "{bytes} bytes in {seconds} s ({rate} MB/s)",
        &[
            ("bytes", &bytes.to_string()),
            ("seconds", &format!("{secs:.2}")),
            ("rate", &format!("{:.1}", bytes as f64 / secs / 1_000_000.0)),
        ],
    )
}

#[async_trait]
impl Backend for SftpBackend {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            set_mtime: true,
            resume_download: true,
            resume_upload: true,
            real_folders: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        self.console.sent("pwd");
        let name = self
            .sftp
            .realpath(".")
            .await
            .map_err(|e| self.fail(e, "."))?;
        let home = name
            .files
            .first()
            .map(|f| f.filename.clone())
            .filter(|p| p.starts_with('/'))
            .unwrap_or_else(|| "/".to_string());
        self.console.received(home.clone());
        Ok(home)
    }

    async fn list(&mut self, dir: &str) -> Result<Vec<Entry>> {
        self.console.sent(format!("ls {dir}"));
        let handle = self
            .sftp
            .opendir(dir)
            .await
            .map_err(|e| self.fail(e, dir))?
            .handle;
        let mut files = Vec::new();
        let read = loop {
            match self.sftp.readdir(handle.clone()).await {
                Ok(name) => files.extend(name.files),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let _ = self.close(handle).await;
        read.map_err(|e| self.fail(e, dir))?;

        let mut entries = Vec::with_capacity(files.len());
        for f in &files {
            if let Some((owner, group)) = longname_owner(&f.longname) {
                if let Some(uid) = f.attrs.uid {
                    self.names.insert((false, uid), owner);
                }
                if let Some(gid) = f.attrs.gid {
                    self.names.insert((true, gid), group);
                }
            }
        }
        for f in files {
            let name = f.filename.clone();
            if name == "." || name == ".." {
                continue;
            }
            let mut entry = self.entry(name, &f.attrs);
            if let Some((owner, group)) = longname_owner(&f.longname) {
                entry.owner = Some(owner);
                entry.group = Some(group);
            }
            entries.push(entry);
        }

        // Links are resolved together: a folder of them would otherwise
        // cost two round trips each, one after the other.
        let this = &*self;
        let links: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].is_link).collect();
        let resolved: Vec<(usize, Entry)> = stream::iter(links)
            .map(|i| {
                let mut e = entries[i].clone();
                let full = path::join(dir, &e.name);
                async move {
                    this.follow(&full, &mut e).await;
                    (i, e)
                }
            })
            .buffer_unordered(16)
            .collect()
            .await;
        for (i, e) in resolved {
            entries[i] = e;
        }
        self.console.received(plural_items(entries.len()));
        Ok(entries)
    }

    async fn stat(&mut self, target: &str) -> Result<Option<Entry>> {
        self.console.sent(format!("stat {target}"));
        let attrs = match self.sftp.lstat(target).await {
            Ok(a) => a.attrs,
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {
                self.console.received(s.error_message.trim().to_string());
                return Ok(None);
            }
            Err(e) => return Err(self.fail(e, target)),
        };
        let name = match path::name(target) {
            "" => "/".to_string(),
            n => n.to_string(),
        };
        let mut entry = self.entry(name, &attrs);
        if entry.is_link {
            self.follow(target, &mut entry).await;
        }
        self.console.received(match (entry.is_dir, entry.size) {
            (true, _) => i18n("folder"),
            (false, Some(size)) => i18n_f("{size} bytes", &[("size", &size.to_string())]),
            (false, None) => i18n("file"),
        });
        Ok(Some(entry))
    }

    async fn mkdir(&mut self, dir: &str) -> Result<()> {
        self.console.sent(format!("mkdir {dir}"));
        match self.sftp.mkdir(dir, FileAttributes::empty()).await {
            Ok(status) => {
                self.reply_ok(status);
                Ok(())
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Failure => {
                // OpenSSH reports an existing name as a bare "Failure".
                let err = self.fail(SftpError::Status(s), dir);
                if self.sftp.lstat(dir).await.is_ok() {
                    Err(Error::protocol(i18n(
                        "An item with that name already exists.",
                    )))
                } else {
                    Err(err)
                }
            }
            Err(e) => Err(self.fail(e, dir)),
        }
    }

    async fn remove_file(&mut self, file: &str) -> Result<()> {
        self.console.sent(format!("rm {file}"));
        let status = self
            .sftp
            .remove(file)
            .await
            .map_err(|e| self.fail(e, file))?;
        self.reply_ok(status);
        Ok(())
    }

    async fn remove_dir(&mut self, dir: &str) -> Result<()> {
        self.console.sent(format!("rmdir {dir}"));
        match self.sftp.rmdir(dir).await {
            Ok(status) => {
                self.reply_ok(status);
                Ok(())
            }
            // A folder with something in it is the usual reason, but SFTP v3
            // has no code to say so.
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Failure => {
                let _ = self.fail(SftpError::Status(s), dir);
                Err(Error::protocol(i18n_f(
                    "{path} could not be removed. It may not be empty.",
                    &[("path", dir)],
                )))
            }
            Err(e) => Err(self.fail(e, dir)),
        }
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.console.sent(format!("rename {from} {to}"));
        match self.sftp.rename(from, to).await {
            Ok(status) => {
                self.reply_ok(status);
                Ok(())
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Failure => {
                // SFTP v3 refuses to rename over an existing item but says
                // only "Failure"; find out whether that is why.
                let err = self.fail(SftpError::Status(s), from);
                if self.sftp.lstat(to).await.is_ok() {
                    Err(Error::protocol(i18n(
                        "An item with that name already exists.",
                    )))
                } else {
                    Err(err)
                }
            }
            Err(e) => Err(self.fail(e, from)),
        }
    }

    async fn chmod(&mut self, target: &str, mode: u32) -> Result<()> {
        let mode = mode & 0o7777;
        self.console.sent(format!("chmod {mode:o} {target}"));
        let attrs = FileAttributes {
            permissions: Some(mode),
            ..FileAttributes::empty()
        };
        let status = self
            .sftp
            .setstat(target, attrs)
            .await
            .map_err(|e| self.fail(e, target))?;
        self.reply_ok(status);
        Ok(())
    }

    async fn set_mtime(&mut self, target: &str, mtime: i64) -> Result<()> {
        let when = chrono::DateTime::from_timestamp(mtime, 0)
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| mtime.to_string());
        self.console.sent(format!("touch {target} {when}"));
        // SFTP v3 sets both times or neither.
        let t = mtime.clamp(0, u32::MAX as i64) as u32;
        let attrs = FileAttributes {
            atime: Some(t),
            mtime: Some(t),
            ..FileAttributes::empty()
        };
        let status = self
            .sftp
            .setstat(target, attrs)
            .await
            .map_err(|e| self.fail(e, target))?;
        self.reply_ok(status);
        Ok(())
    }

    async fn download(
        &mut self,
        file: &str,
        offset: u64,
        out: AnyWrite<'_>,
        progress: &Progress,
    ) -> Result<()> {
        if offset > 0 {
            self.console.sent(i18n_f(
                "get {path} from byte {offset}",
                &[("path", file), ("offset", &offset.to_string())],
            ));
        } else {
            self.console.sent(format!("get {file}"));
        }
        let handle = self
            .sftp
            .open(file, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|e| self.fail(e, file))?
            .handle;
        let started = Instant::now();
        let result =
            transfer::download(&self.sftp, &handle, offset, self.read_len, out, progress).await;
        let _ = self.close(handle).await;
        let n = result.map_err(|f| self.fault(f, file))?;
        self.console.received(rate(n, started));
        Ok(())
    }

    async fn upload(
        &mut self,
        file: &str,
        offset: u64,
        input: AnyRead<'_>,
        _size: u64,
        progress: &Progress,
    ) -> Result<()> {
        let flags = if offset > 0 {
            self.console.sent(i18n_f(
                "put {path} from byte {offset}",
                &[("path", file), ("offset", &offset.to_string())],
            ));
            OpenFlags::WRITE | OpenFlags::CREATE
        } else {
            self.console.sent(format!("put {file}"));
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE
        };
        let handle = self
            .sftp
            .open(file, flags, FileAttributes::empty())
            .await
            .map_err(|e| self.fail(e, file))?
            .handle;
        if offset > 0 {
            // Anything past the resume point is stale; cut it so the file
            // ends where the new data does, as a local resume would.
            let size = FileAttributes {
                size: Some(offset),
                ..FileAttributes::empty()
            };
            if let Err(e) = self.sftp.fsetstat(handle.clone(), size).await {
                tracing::debug!("could not truncate {file} to {offset}: {e}");
            }
        }
        let started = Instant::now();
        let result =
            transfer::upload(&self.sftp, &handle, offset, self.write_len, input, progress).await;
        // The close reply is where some servers report a failed write.
        let closed = self.close(handle).await;
        let n = result.map_err(|f| self.fault(f, file))?;
        closed.map_err(|e| self.fail(e, file))?;
        self.console.received(rate(n, started));
        Ok(())
    }

    async fn keepalive(&mut self) -> Result<()> {
        self.sftp
            .realpath(".")
            .await
            .map(|_| ())
            .map_err(|e| self.fail(e, "."))
    }

    async fn disconnect(&mut self) {
        let _ = self.sftp.close_session();
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.ssh
                .disconnect(russh::Disconnect::ByApplication, "", "en"),
        )
        .await;
        self.console.info(i18n("Disconnected"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::Status;

    #[test]
    fn longname_gives_owner_and_group() {
        assert_eq!(
            longname_owner("-rw-r--r--    1 jason    staff        1234 Dec  3 11:54 notes.txt"),
            Some(("jason".into(), "staff".into()))
        );
        assert_eq!(
            longname_owner("drwxr-xr-x+  12 www-data www-data 4096 Jan  1  2024 site"),
            Some(("www-data".into(), "www-data".into()))
        );
        assert_eq!(longname_owner(""), None);
        assert_eq!(longname_owner("notes.txt"), None);
        assert_eq!(longname_owner("some free-form text from a server"), None);
    }

    fn status(code: StatusCode) -> SftpError {
        SftpError::Status(Status {
            id: 1,
            status_code: code,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    #[test]
    fn errors_sort_by_what_can_be_done() {
        let kind = |e: SftpError, closed| classify(&e, "x", "/p", closed).kind;
        assert_eq!(
            kind(status(StatusCode::NoSuchFile), false),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(status(StatusCode::PermissionDenied), false),
            ErrorKind::Permission
        );
        assert_eq!(
            kind(status(StatusCode::Failure), false),
            ErrorKind::Protocol
        );
        assert_eq!(
            kind(status(StatusCode::ConnectionLost), false),
            ErrorKind::Connection
        );
        assert_eq!(
            kind(status(StatusCode::Failure), true),
            ErrorKind::Connection
        );
        assert_eq!(kind(SftpError::Timeout, false), ErrorKind::Connection);
        assert_eq!(
            kind(
                SftpError::UnexpectedBehavior("session closed".into()),
                false
            ),
            ErrorKind::Connection
        );
    }

    #[test]
    fn server_limits_are_kept_within_a_packet() {
        assert_eq!(clamp_len(261_120), 261_120);
        assert_eq!(clamp_len(1 << 30), transfer::MAX_CHUNK);
        assert_eq!(clamp_len(0), 1024);
    }
}
