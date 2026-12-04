//! The tokio runtime the protocols run on, and the one channel everything
//! they have to tell the window goes through.
//!
//! The GTK main thread never waits on the network: it hands work to the
//! runtime and reads [`UiEvent`]s back in its own main loop.

use std::future::Future;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::console::ConsoleLine;
use crate::remote::Prompter;

/// Something for the window to show or answer.
pub enum UiEvent {
    Console(ConsoleLine),
    Transfer(crate::transfer::TransferEvent),
    Prompt(Prompt),
    /// A browsing connection changed state.
    Session {
        site_id: String,
        /// Which connection: the console id of the session that sent it, so
        /// a late word from a closed connection is told from the live one.
        conn: u64,
        state: crate::session::SessionState,
    },
    /// A file opened for editing was saved and has gone back to the server,
    /// or failed to.
    EditSynced {
        name: String,
        error: Option<String>,
    },
}

/// A question that needs the user. The asker waits on `reply`.
pub enum Prompt {
    HostKey {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        changed: bool,
        reply: oneshot::Sender<bool>,
    },
    Certificate {
        host: String,
        fingerprint: String,
        reason: String,
        reply: oneshot::Sender<bool>,
    },
    /// A site's password, with whether to save it to the keyring.
    Password {
        site_name: String,
        address: String,
        /// Why it is asked again: the server's refusal.
        note: Option<String>,
        can_remember: bool,
        reply: oneshot::Sender<Option<(String, bool)>>,
    },
    /// The server refused the key: the account's password to install it.
    InstallKey {
        site_name: String,
        address: String,
        /// The server's refusal.
        reason: String,
        /// The public keys that would be added, authorized_keys lines.
        keys: Vec<String>,
        /// Why it is asked again: the password did not work.
        note: Option<String>,
        reply: oneshot::Sender<Option<String>>,
    },
    Secret {
        host: String,
        prompt: String,
        reply: oneshot::Sender<Option<String>>,
    },
    Conflict {
        name: String,
        /// Where the file comes from and where it goes, as the dialog names them.
        source_place: String,
        dest_place: String,
        source_size: Option<u64>,
        source_mtime: Option<i64>,
        dest_size: Option<u64>,
        dest_mtime: Option<i64>,
        reply: oneshot::Sender<(crate::config::ConflictPolicy, bool)>,
    },
}

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static EVENTS: OnceLock<async_channel::Sender<UiEvent>> = OnceLock::new();

/// Start the runtime and open the event channel; the window reads the
/// receiver. Call once.
pub fn init() -> async_channel::Receiver<UiEvent> {
    let (tx, rx) = async_channel::unbounded();
    let _ = EVENTS.set(tx);
    let _ = rt();
    rx
}

pub fn rt() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("cargo-net")
            .build()
            .expect("the tokio runtime starts")
    })
}

pub fn spawn<F>(f: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    rt().spawn(f)
}

/// Run `f` on the runtime and wait for it from the GTK main loop.
pub async fn run<F, T>(f: F) -> T
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    rt().spawn(async move {
        let _ = tx.send(f.await);
    });
    rx.await.expect("the runtime task finishes")
}

/// Hand an event to the window. Without a window (the probe example, the
/// tests) console lines go to stderr when CARGO_FTP_CONSOLE_STDERR is set.
pub fn emit(ev: UiEvent) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(ev);
    } else if let UiEvent::Console(line) = ev {
        if std::env::var_os("CARGO_FTP_CONSOLE_STDERR").is_some() {
            eprintln!("[{}] {:?}: {}", line.label, line.kind, line.text);
        }
    }
}

/// Puts a backend's questions to the user through the window.
pub struct UiPrompter;

impl UiPrompter {
    pub fn shared() -> Arc<dyn Prompter> {
        Arc::new(UiPrompter)
    }
}

#[async_trait]
impl Prompter for UiPrompter {
    async fn confirm_host_key(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
        changed: bool,
    ) -> bool {
        let (reply, rx) = oneshot::channel();
        emit(UiEvent::Prompt(Prompt::HostKey {
            host: host.to_string(),
            port,
            algorithm: algorithm.to_string(),
            fingerprint: fingerprint.to_string(),
            changed,
            reply,
        }));
        rx.await.unwrap_or(false)
    }

    async fn confirm_certificate(&self, host: &str, fingerprint: &str, reason: &str) -> bool {
        let (reply, rx) = oneshot::channel();
        emit(UiEvent::Prompt(Prompt::Certificate {
            host: host.to_string(),
            fingerprint: fingerprint.to_string(),
            reason: reason.to_string(),
            reply,
        }));
        rx.await.unwrap_or(false)
    }

    async fn ask_secret(&self, host: &str, prompt: &str) -> Option<String> {
        let (reply, rx) = oneshot::channel();
        emit(UiEvent::Prompt(Prompt::Secret {
            host: host.to_string(),
            prompt: prompt.to_string(),
            reply,
        }));
        rx.await.ok().flatten()
    }
}

/// A prompter that answers every question the same way, for the probe
/// example and tests.
pub struct FixedPrompter {
    pub trust: bool,
    pub secret: Option<String>,
}

#[async_trait]
impl Prompter for FixedPrompter {
    async fn confirm_host_key(&self, _: &str, _: u16, _: &str, fp: &str, _: bool) -> bool {
        eprintln!("host key {fp}: {}", if self.trust { "trusted" } else { "refused" });
        self.trust
    }
    async fn confirm_certificate(&self, _: &str, fp: &str, reason: &str) -> bool {
        eprintln!("certificate {fp} ({reason}): {}", if self.trust { "trusted" } else { "refused" });
        self.trust
    }
    async fn ask_secret(&self, _: &str, _: &str) -> Option<String> {
        self.secret.clone()
    }
}
