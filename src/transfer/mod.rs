//! The transfer queue.
//!
//! Each request the window makes (the files dropped on a pane, a Download,
//! a Synchronize) becomes one job, one row in the Transfers list, however
//! many files it holds. Jobs run side by side up to the "Simultaneous
//! transfers" setting, each over a connection of its own from [`pool`], so
//! browsing stays responsive. Progress is reported a few times a second.

mod job;
pub mod plan;
pub mod pool;
mod relay;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use tokio::sync::{mpsc, oneshot};

use crate::config::ConflictPolicy;
use crate::remote::Progress;
use crate::runtime::{self, UiEvent};
use crate::sites::Site;

pub use plan::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
    /// Synchronize: either way, and deletions.
    Sync,
    /// From one server to another.
    Relay,
}

/// One file or folder to move.
#[derive(Clone, Debug)]
pub struct Item {
    pub local: PathBuf,
    pub remote: String,
    pub is_dir: bool,
}

/// One file or folder to copy from one server to another.
#[derive(Clone, Debug)]
pub struct RelayItem {
    pub from: String,
    pub to: String,
    pub is_dir: bool,
}

/// What a job does.
#[derive(Clone, Debug)]
pub enum Work {
    /// Copy these items one way, folders with everything in them.
    Copy { direction: Direction, items: Vec<Item> },
    /// Carry out a plan made beforehand (Synchronize).
    Plan(Vec<Action>),
    /// Copy these items from the `from` server to the request's site.
    Relay { from: Box<Site>, items: Vec<RelayItem> },
}

/// A job to queue.
#[derive(Clone)]
pub struct Request {
    pub site: Site,
    /// The row's title.
    pub title: String,
    pub work: Work,
    /// Overrides the Settings policy for files that already exist.
    pub policy: Option<ConflictPolicy>,
    /// Told whether the job succeeded (files opened for editing wait on it).
    pub done: Option<Arc<std::sync::Mutex<Option<oneshot::Sender<bool>>>>>,
}

impl Request {
    pub fn copy(site: &Site, direction: Direction, items: Vec<Item>) -> Request {
        let title = match items.as_slice() {
            [one] => crate::remote::path::name(&one.remote).to_string(),
            many => crate::i18n::ni18n_f(
                "{n} item",
                "{n} items",
                many.len() as u32,
                &[("n", &many.len().to_string())],
            ),
        };
        Request {
            site: site.clone(),
            title,
            work: Work::Copy { direction, items },
            policy: None,
            done: None,
        }
    }

    /// Copy `items` from the server `from` to the server `to`.
    pub fn relay(from: &Site, to: &Site, items: Vec<RelayItem>) -> Request {
        let title = match items.as_slice() {
            [one] => crate::remote::path::name(&one.from).to_string(),
            many => crate::i18n::ni18n_f(
                "{n} item",
                "{n} items",
                many.len() as u32,
                &[("n", &many.len().to_string())],
            ),
        };
        Request {
            site: to.clone(),
            title,
            work: Work::Relay { from: Box::new(from.clone()), items },
            policy: None,
            done: None,
        }
    }

    pub fn direction(&self) -> Direction {
        match &self.work {
            Work::Copy { direction, .. } => *direction,
            Work::Plan(_) => Direction::Sync,
            Work::Relay { .. } => Direction::Relay,
        }
    }

    /// The server the files come from, for a copy between servers.
    pub fn from_name(&self) -> Option<String> {
        match &self.work {
            Work::Relay { from, .. } => Some(from.display_name()),
            _ => None,
        }
    }

    fn added(&self, id: u64) -> TransferEvent {
        TransferEvent::Added {
            id,
            title: self.title.clone(),
            site_id: self.site.id.clone(),
            site_name: self.site.display_name(),
            from_name: self.from_name(),
            direction: self.direction(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Finished, but some files did not go through.
    Partial(String),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub enum TransferEvent {
    Added {
        id: u64,
        title: String,
        /// The site the job works on: for a copy between servers, the one
        /// the files go to.
        site_id: String,
        site_name: String,
        /// For a copy between servers, the one the files come from.
        from_name: Option<String>,
        direction: Direction,
    },
    Started {
        id: u64,
    },
    Progress {
        id: u64,
        done: u64,
        total: u64,
        /// Bytes a second, smoothed.
        rate: f64,
        files_done: u32,
        files_total: u32,
        /// The file being moved, within a folder.
        current: String,
    },
    Finished {
        id: u64,
        outcome: Outcome,
    },
}

enum Cmd {
    Enqueue(u64, Request),
    Cancel(u64),
    CancelAll,
    Retry(u64),
    JobDone(u64),
}

struct Manager {
    queue: VecDeque<(u64, Request)>,
    running: HashMap<u64, Progress>,
    /// Requests kept for Retry.
    history: HashMap<u64, Request>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn sender() -> &'static mpsc::UnboundedSender<Cmd> {
    static TX: OnceLock<mpsc::UnboundedSender<Cmd>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        let me = tx.clone();
        runtime::spawn(manage(rx, me));
        tx
    })
}

/// Queue a job; its id names its row.
pub fn enqueue(req: Request) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let _ = sender().send(Cmd::Enqueue(id, req));
    id
}

pub fn cancel(id: u64) {
    let _ = sender().send(Cmd::Cancel(id));
}

pub fn cancel_all() {
    let _ = sender().send(Cmd::CancelAll);
}

/// Run a finished job again, under the same row.
pub fn retry(id: u64) {
    let _ = sender().send(Cmd::Retry(id));
}

fn emit(ev: TransferEvent) {
    runtime::emit(UiEvent::Transfer(ev));
}

async fn manage(mut rx: mpsc::UnboundedReceiver<Cmd>, me: mpsc::UnboundedSender<Cmd>) {
    let mut m = Manager {
        queue: VecDeque::new(),
        running: HashMap::new(),
        history: HashMap::new(),
    };
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Cmd::Enqueue(id, req) => {
                emit(req.added(id));
                // Kept from the start, so a job stopped before it ran can be
                // tried again too.
                m.history.insert(id, req.clone());
                m.queue.push_back((id, req));
            }
            Cmd::Retry(id) => {
                if let Some(req) = m.history.get(&id).cloned() {
                    if !m.running.contains_key(&id) && !m.queue.iter().any(|(i, _)| *i == id) {
                        emit(req.added(id));
                        m.queue.push_back((id, req));
                    }
                }
            }
            Cmd::Cancel(id) => {
                if let Some(p) = m.running.get(&id) {
                    p.cancel.store(true, Ordering::Relaxed);
                } else if let Some(pos) = m.queue.iter().position(|(i, _)| *i == id) {
                    m.queue.remove(pos);
                    emit(TransferEvent::Finished {
                        id,
                        outcome: Outcome::Cancelled,
                    });
                }
            }
            Cmd::CancelAll => {
                for (id, _) in m.queue.drain(..) {
                    emit(TransferEvent::Finished {
                        id,
                        outcome: Outcome::Cancelled,
                    });
                }
                for p in m.running.values() {
                    p.cancel.store(true, Ordering::Relaxed);
                }
            }
            Cmd::JobDone(id) => {
                m.running.remove(&id);
            }
        }
        let limit = crate::config::get().concurrent_transfers.clamp(1, 10) as usize;
        while m.running.len() < limit {
            let Some((id, req)) = m.queue.pop_front() else { break };
            let progress = Progress::default();
            m.running.insert(id, progress.clone());
            let me = me.clone();
            runtime::spawn(async move {
                emit(TransferEvent::Started { id });
                let outcome = match req.work {
                    Work::Relay { .. } => relay::run(id, req.clone(), progress).await,
                    _ => job::run(id, req.clone(), progress).await,
                };
                if let Some(done) = &req.done {
                    if let Some(tx) = done.lock().ok().and_then(|mut d| d.take()) {
                        let _ = tx.send(outcome == Outcome::Done);
                    }
                }
                emit(TransferEvent::Finished { id, outcome });
                let _ = me.send(Cmd::JobDone(id));
            });
        }
    }
}
