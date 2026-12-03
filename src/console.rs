//! The transcript of every connection: each command sent, each reply, and
//! what the app noted along the way. Backends write to a [`Console`]; the
//! lines reach the console panel through the UI event channel.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// What a console line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// A command the app sent.
    Sent,
    /// The server's answer.
    Received,
    /// What the app did or noticed.
    Info,
    Error,
}

#[derive(Clone, Debug)]
pub struct ConsoleLine {
    /// Which connection wrote it.
    pub conn: u64,
    /// The connection's name in the console ("example.com", "example.com, transfer").
    pub label: Arc<str>,
    pub kind: LineKind,
    pub text: String,
    pub time: chrono::DateTime<chrono::Local>,
}

/// One connection's pen.
#[derive(Clone, Debug)]
pub struct Console {
    conn: u64,
    label: Arc<str>,
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

impl Console {
    pub fn new(label: impl Into<String>) -> Self {
        Console {
            conn: NEXT_CONN.fetch_add(1, Ordering::Relaxed),
            label: label.into().into(),
        }
    }

    pub fn conn(&self) -> u64 {
        self.conn
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    fn write(&self, kind: LineKind, text: String) {
        tracing::debug!(target: "console", "[{}] {:?} {}", self.label, kind, text);
        crate::runtime::emit(crate::runtime::UiEvent::Console(ConsoleLine {
            conn: self.conn,
            label: self.label.clone(),
            kind,
            text,
            time: chrono::Local::now(),
        }));
    }

    pub fn sent(&self, text: impl Into<String>) {
        self.write(LineKind::Sent, text.into());
    }

    pub fn received(&self, text: impl Into<String>) {
        self.write(LineKind::Received, text.into());
    }

    pub fn info(&self, text: impl Into<String>) {
        self.write(LineKind::Info, text.into());
    }

    pub fn error(&self, text: impl Into<String>) {
        self.write(LineKind::Error, text.into());
    }
}
