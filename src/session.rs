//! A live connection to a site, for browsing: one actor task on the
//! runtime owns the backend and runs one command at a time, keeps the
//! connection alive while idle, and reconnects once when the network drops
//! under a command.
//!
//! Transfers do not go through here: they open their own connections
//! (`transfer::pool`), so a long upload never stalls the listing.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};

use crate::console::Console;
use crate::i18n::{i18n, i18n_f};
use crate::remote::{self, Backend, Caps, ConnectSpec, Entry, Error, ErrorKind, Prompter, Result};
use crate::runtime::{self, Prompt, UiEvent};
use crate::sites::Site;

/// What the rail shows about a site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Connected,
    Reconnecting,
    Closed,
    Failed,
}

enum Op {
    Home,
    List(String),
    Stat(String),
    Mkdir(String),
    /// An empty file.
    Touch(String),
    /// Paths and whether each is a folder (removed with what it holds).
    Remove(Vec<(String, bool)>),
    Rename(String, String),
    Chmod(Vec<String>, u32),
}

enum Out {
    Text(String),
    Entries(Vec<Entry>),
    Entry(Option<Entry>),
    Unit,
}

struct Cmd {
    op: Op,
    reply: oneshot::Sender<Result<Out>>,
}

/// The window's handle on a connection. Dropping every clone closes it.
#[derive(Clone)]
pub struct Session {
    tx: mpsc::UnboundedSender<Cmd>,
    pub caps: Caps,
    pub console: Console,
    pub home: String,
}

impl Session {
    /// Connect to `site` (asking for a password when none is saved) and
    /// start the session's task. Runs on the runtime.
    pub async fn open(site: Site, prompter: Arc<dyn Prompter>) -> Result<Session> {
        let console = Console::new(site.display_name());
        let mut spec = site.spec(load_secret(&site).await);
        let mut backend = connect_with_password(&site, &mut spec, &console, &prompter).await?;
        let home = match backend.home().await {
            Ok(h) => h,
            Err(e) => {
                backend.disconnect().await;
                return Err(e);
            }
        };
        let caps = backend.caps();
        let (tx, rx) = mpsc::unbounded_channel();
        let site_id = site.id.clone();
        let c = console.clone();
        runtime::spawn(run(site_id, spec, c, prompter, backend, rx));
        Ok(Session {
            tx,
            caps,
            console,
            home,
        })
    }

    async fn call(&self, op: Op) -> Result<Out> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd { op, reply })
            .map_err(|_| Error::connection(i18n("The connection is closed.")))?;
        rx.await
            .map_err(|_| Error::connection(i18n("The connection is closed.")))?
    }

    pub async fn home(&self) -> Result<String> {
        match self.call(Op::Home).await? {
            Out::Text(t) => Ok(t),
            _ => unreachable!(),
        }
    }

    pub async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        match self.call(Op::List(path.to_string())).await? {
            Out::Entries(e) => Ok(e),
            _ => unreachable!(),
        }
    }

    pub async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        match self.call(Op::Stat(path.to_string())).await? {
            Out::Entry(e) => Ok(e),
            _ => unreachable!(),
        }
    }

    pub async fn mkdir(&self, path: &str) -> Result<()> {
        self.call(Op::Mkdir(path.to_string())).await.map(|_| ())
    }

    pub async fn touch(&self, path: &str) -> Result<()> {
        self.call(Op::Touch(path.to_string())).await.map(|_| ())
    }

    pub async fn remove(&self, items: Vec<(String, bool)>) -> Result<()> {
        self.call(Op::Remove(items)).await.map(|_| ())
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.call(Op::Rename(from.to_string(), to.to_string()))
            .await
            .map(|_| ())
    }

    pub async fn chmod(&self, paths: Vec<String>, mode: u32) -> Result<()> {
        self.call(Op::Chmod(paths, mode)).await.map(|_| ())
    }
}

/// The site's saved secret, read off the main thread (the keyring blocks).
pub async fn load_secret(site: &Site) -> Option<String> {
    if site.transient {
        return crate::secrets::transient(&site.id);
    }
    let id = site.id.clone();
    let saved = tokio::task::spawn_blocking(move || crate::secrets::load(&id))
        .await
        .ok()
        .flatten();
    // A password typed without "Remember" still serves the transfers'
    // connections until the app quits.
    // One typed this session wins: it is the one that last worked, where a
    // saved one may be stale.
    crate::secrets::transient(&site.id).or(saved)
}

/// Connect, asking for the password when the site has none saved or the
/// server turns the saved one down; a password typed with "Remember" on is
/// saved to the keyring once it works.
pub async fn connect_with_password(
    site: &Site,
    spec: &mut ConnectSpec,
    console: &Console,
    prompter: &Arc<dyn Prompter>,
) -> Result<Box<dyn Backend>> {
    let needs_password = spec.auth == remote::AuthMethod::Password;
    let mut remember = false;
    let mut retry_note: Option<String> = None;
    for attempt in 0..4 {
        if needs_password && (spec.secret.as_deref().unwrap_or("").is_empty() || retry_note.is_some()) {
            match ask_password(site, retry_note.take()).await {
                Some((pw, keep)) => {
                    spec.secret = Some(pw);
                    remember = keep;
                }
                None => return Err(Error::new(ErrorKind::Cancelled, i18n("Cancelled"))),
            }
        }
        match remote::connect(spec, console.clone(), prompter.clone()).await {
            Ok(b) => {
                if let Some(pw) = spec.secret.as_deref().filter(|p| !p.is_empty()) {
                    crate::secrets::set_transient(&site.id, pw);
                }
                if remember && !site.transient {
                    let id = site.id.clone();
                    let pw = spec.secret.clone().unwrap_or_default();
                    let _ = tokio::task::spawn_blocking(move || crate::secrets::store(&id, &pw)).await;
                }
                return Ok(b);
            }
            Err(e) if e.kind == ErrorKind::Auth && needs_password && attempt < 3 => {
                retry_note = Some(e.message.clone());
            }
            Err(e) if e.kind == ErrorKind::KeyRefused => {
                return install_key_and_connect(site, spec, console, prompter, e).await;
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::auth(i18n("The server did not accept the password.")))
}

/// The server refused the key but takes a password: offer to install the
/// key with the password, as `ssh-copy-id` does, then sign in with the key.
/// Turned down or not possible, the refusal stands.
async fn install_key_and_connect(
    site: &Site,
    spec: &ConnectSpec,
    console: &Console,
    prompter: &Arc<dyn Prompter>,
    refusal: Error,
) -> Result<Box<dyn Backend>> {
    let keys = match remote::sftp::public_keys(spec, console, prompter.as_ref()).await {
        Ok(k) if !k.is_empty() => k,
        Ok(_) => return Err(refusal),
        Err(e) => {
            console.error(e.message.clone());
            return Err(refusal);
        }
    };
    let mut note = None;
    for _ in 0..3 {
        let Some(password) = ask_install(site, &refusal.message, &keys, note.take()).await else {
            return Err(refusal);
        };
        match remote::sftp::install::install_keys(spec, password, &keys, console.clone(), prompter.clone()).await {
            Ok(_) => {
                return match remote::connect(spec, console.clone(), prompter.clone()).await {
                    Err(e) if e.kind == ErrorKind::KeyRefused => Err(Error::auth(i18n(
                        "The key is in ~/.ssh/authorized_keys, but the server still refuses it. sshd ignores keys when the home folder or ~/.ssh can be written by others.",
                    ))),
                    other => other,
                };
            }
            Err(e) if e.kind == ErrorKind::Auth => note = Some(e.message),
            Err(e) => return Err(e),
        }
    }
    Err(refusal)
}

async fn ask_install(site: &Site, reason: &str, keys: &[String], note: Option<String>) -> Option<String> {
    let (reply, rx) = oneshot::channel();
    runtime::emit(UiEvent::Prompt(Prompt::InstallKey {
        site_name: site.display_name(),
        address: site.address(),
        reason: reason.to_string(),
        keys: keys.to_vec(),
        note,
        reply,
    }));
    rx.await.ok().flatten()
}

async fn ask_password(site: &Site, note: Option<String>) -> Option<(String, bool)> {
    let (reply, rx) = oneshot::channel();
    runtime::emit(UiEvent::Prompt(Prompt::Password {
        site_name: site.display_name(),
        address: site.address(),
        note,
        can_remember: !site.transient,
        reply,
    }));
    rx.await.ok().flatten()
}

fn emit_state(site_id: &str, conn: u64, state: SessionState) {
    runtime::emit(UiEvent::Session {
        site_id: site_id.to_string(),
        conn,
        state,
    });
}

async fn exec(b: &mut dyn Backend, op: &Op) -> Result<Out> {
    match op {
        Op::Home => b.home().await.map(Out::Text),
        Op::List(p) => b.list(p).await.map(Out::Entries),
        Op::Stat(p) => b.stat(p).await.map(Out::Entry),
        Op::Mkdir(p) => b.mkdir(p).await.map(|_| Out::Unit),
        Op::Touch(p) => {
            let mut empty = tokio::io::empty();
            b.upload(p, 0, &mut empty, 0, &remote::Progress::default())
                .await
                .map(|_| Out::Unit)
        }
        Op::Remove(items) => {
            for (p, dir) in items {
                remote::remove_recursive(b, p, *dir).await?;
            }
            Ok(Out::Unit)
        }
        Op::Rename(f, t) => b.rename(f, t).await.map(|_| Out::Unit),
        Op::Chmod(paths, mode) => {
            for p in paths {
                b.chmod(p, *mode).await?;
            }
            Ok(Out::Unit)
        }
    }
}

async fn run(
    site_id: String,
    spec: ConnectSpec,
    console: Console,
    prompter: Arc<dyn Prompter>,
    backend: Box<dyn Backend>,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
) {
    emit_state(&site_id, console.conn(), SessionState::Connected);
    let mut backend = Some(backend);
    loop {
        let keepalive = crate::config::get().keepalive_secs;
        let next = if keepalive > 0 && backend.is_some() {
            match tokio::time::timeout(std::time::Duration::from_secs(keepalive), rx.recv()).await {
                Ok(c) => c,
                Err(_) => {
                    if let Some(b) = backend.as_mut() {
                        if let Err(e) = b.keepalive().await {
                            console.info(i18n_f(
                                "The idle connection was lost ({reason}); it reopens with the next command.",
                                &[("reason", &e.message)],
                            ));
                            backend = None;
                            let state = if crate::config::get().reconnect {
                                SessionState::Reconnecting
                            } else {
                                SessionState::Failed
                            };
                            emit_state(&site_id, console.conn(), state);
                        }
                    }
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        let Some(cmd) = next else { break };
        let mut result = match backend.as_mut() {
            Some(b) => exec(b.as_mut(), &cmd.op).await,
            None => Err(Error::connection(i18n("Not connected"))),
        };
        if matches!(&result, Err(e) if e.is_connection()) && crate::config::get().reconnect {
            if let Some(mut old) = backend.take() {
                old.disconnect().await;
            }
            emit_state(&site_id, console.conn(), SessionState::Reconnecting);
            console.info(i18n("Reconnecting"));
            match remote::connect(&spec, console.clone(), prompter.clone()).await {
                Ok(mut b) => {
                    emit_state(&site_id, console.conn(), SessionState::Connected);
                    result = exec(b.as_mut(), &cmd.op).await;
                    backend = Some(b);
                }
                Err(e) => {
                    emit_state(&site_id, console.conn(), SessionState::Failed);
                    result = Err(e);
                }
            }
        }
        let _ = cmd.reply.send(result);
    }
    if let Some(mut b) = backend {
        b.disconnect().await;
    }
    console.info(i18n("Disconnected"));
    emit_state(&site_id, console.conn(), SessionState::Closed);
}
