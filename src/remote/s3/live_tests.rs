//! Tests against a real S3-compatible server, skipped unless asked for:
//!
//!   CARGO_S3_TEST_ENDPOINT=http://127.0.0.1:9000 CARGO_S3_TEST_KEY=... \
//!   CARGO_S3_TEST_SECRET=... cargo test s3::live -- --ignored
//!
//! They cover what the probe cannot drive: cancelling a transfer part
//! way, and checking that a cancelled multipart upload was aborted.

use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};

use super::client::Call;
use super::*;
use crate::runtime::FixedPrompter;

const BUCKET: &str = "cargo-live-test";

fn spec(secret: Option<&str>) -> Option<ConnectSpec> {
    let endpoint = std::env::var("CARGO_S3_TEST_ENDPOINT").ok()?;
    Some(ConnectSpec {
        protocol: Some(super::super::Protocol::S3),
        host: endpoint,
        user: std::env::var("CARGO_S3_TEST_KEY").ok()?,
        secret: Some(secret.map(str::to_string).or_else(|| std::env::var("CARGO_S3_TEST_SECRET").ok())?),
        path_style: true,
        timeout_secs: 20,
        verify_tls: true,
        ..ConnectSpec::default()
    })
}

async fn connect(spec: &ConnectSpec) -> Result<S3Backend> {
    let prompter = Arc::new(FixedPrompter {
        trust: false,
        secret: None,
    });
    S3Backend::connect(spec, Console::new("live-test"), prompter).await
}

/// `len` bytes of a repeating pattern that cancels the transfer once
/// `cancel_at` bytes have been read.
struct Source {
    pos: u64,
    len: u64,
    cancel_at: Option<u64>,
    progress: Progress,
}

impl AsyncRead for Source {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        if self.cancel_at.is_some_and(|c| self.pos >= c) {
            self.progress.cancel.store(true, Ordering::Relaxed);
        }
        let n = (buf.remaining() as u64).min(self.len - self.pos) as usize;
        let start = self.pos;
        let bytes: Vec<u8> = (0..n as u64).map(|i| ((start + i) % 251) as u8).collect();
        buf.put_slice(&bytes);
        self.pos += n as u64;
        Poll::Ready(Ok(()))
    }
}

async fn put(b: &mut S3Backend, key: &str, len: u64, cancel_at: Option<u64>) -> Result<()> {
    let progress = Progress::default();
    let mut src = Source {
        pos: 0,
        len,
        cancel_at,
        progress: progress.clone(),
    };
    b.upload(&format!("/{BUCKET}/{key}"), 0, &mut src, len, &progress).await
}

#[tokio::test]
#[ignore]
async fn live_transfers_and_cancels() {
    let Some(spec) = spec(None) else {
        eprintln!("CARGO_S3_TEST_ENDPOINT and friends are not set; skipping");
        return;
    };
    let mut b = connect(&spec).await.expect("connects");
    if b.stat(&format!("/{BUCKET}")).await.unwrap().is_none() {
        b.mkdir(&format!("/{BUCKET}")).await.unwrap();
    }

    // A streamed single PUT, read back whole.
    const MB: u64 = 1024 * 1024;
    put(&mut b, "single.bin", 30 * MB, None).await.unwrap();
    let e = b.stat(&format!("/{BUCKET}/single.bin")).await.unwrap().unwrap();
    assert_eq!(e.size, Some(30 * MB));
    let mut out = Vec::new();
    b.download(&format!("/{BUCKET}/single.bin"), 0, &mut out, &Progress::default())
        .await
        .unwrap();
    assert_eq!(out.len() as u64, 30 * MB);
    assert!(out.iter().enumerate().all(|(i, &v)| v == (i as u64 % 251) as u8));

    // Cancelled part way: no object is left behind.
    let err = put(&mut b, "cancelled.bin", 30 * MB, Some(10 * MB)).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    assert!(b.stat(&format!("/{BUCKET}/cancelled.bin")).await.unwrap().is_none());

    // A cancelled multipart upload is aborted, not left to be billed.
    let err = put(&mut b, "multi.bin", 100 * MB, Some(40 * MB)).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    let uploads = b
        .c
        .send_text(Call::new(Method::GET, Some(BUCKET), "").query("uploads", ""))
        .await
        .unwrap();
    assert!(!uploads.contains("multi.bin"), "upload left open: {uploads}");
    assert!(b.stat(&format!("/{BUCKET}/multi.bin")).await.unwrap().is_none());

    super::super::remove_recursive(&mut b, &format!("/{BUCKET}"), true)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn live_bad_secret_is_an_auth_error() {
    let Some(spec) = spec(Some("not-the-secret")) else {
        return;
    };
    let err = connect(&spec).await.err().expect("refused");
    assert_eq!(err.kind, ErrorKind::Auth, "{}", err.message);
}
