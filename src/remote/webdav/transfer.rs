//! Downloads, resumed with a Range request, and uploads, one PUT whose
//! body is fed from the local file while the request is in flight.

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::error::timed_out;
use super::request::{Failed, Req};
use super::WebDavBackend;
use crate::i18n::{i18n, i18n_f};
use crate::remote::{path, AnyRead, AnyWrite, Backend, Error, ErrorKind, Progress, Result};

/// How much of a file goes into the upload channel at a time.
const CHUNK: usize = 256 * 1024;

impl WebDavBackend {
    /// [`Backend::download`]: a GET of `p`, from `offset` on.
    pub(super) async fn get_file(
        &mut self,
        p: &str,
        offset: u64,
        out: AnyWrite<'_>,
        progress: &Progress,
    ) -> Result<()> {
        progress.check()?;
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        let mut headers = HeaderMap::new();
        let mut note = String::new();
        if offset > 0 {
            let range = format!("bytes={offset}-");
            note = format!("Range: {range}");
            headers.insert(
                reqwest::header::RANGE,
                HeaderValue::from_str(&range).expect("ASCII"),
            );
        }
        let res = self
            .send(Req {
                method: Method::GET,
                server_path: &sp,
                dir: false,
                headers,
                body: None,
                note,
                to: None,
            })
            .await?;
        let resp = match res {
            Ok(r) => r,
            Err(f) if f.status == StatusCode::RANGE_NOT_SATISFIABLE => {
                // Asked for bytes past the end: fine when the local copy is
                // already whole, as after a download stopped just before
                // it was marked finished.
                if let Ok(Some(e)) = self.stat(p).await {
                    if e.size == Some(offset) {
                        return Ok(());
                    }
                }
                return Err(Error::protocol(i18n_f(
                    "The local copy of {path} is already as long as the file on the server, or longer.",
                    &[("path", &shown)],
                )));
            }
            Err(f) => return Err(self.status_error(f, &shown)),
        };
        let mut skip = 0u64;
        if offset > 0 {
            if resp.status() == StatusCode::PARTIAL_CONTENT {
                let start = resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(content_range_start);
                if start.is_some_and(|s| s != offset) {
                    return Err(Error::protocol(i18n(
                        "The server sent a different part of the file than asked for.",
                    )));
                }
            } else {
                self.console.info(i18n_f(
                    "The server sent the whole file; skipping the first {n} bytes",
                    &[("n", &offset.to_string())],
                ));
                skip = offset;
            }
        }
        let mut stream = resp.bytes_stream();
        loop {
            progress.check()?;
            let next = tokio::time::timeout(self.timeout, stream.next())
                .await
                .map_err(|_| timed_out())?;
            let Some(chunk) = next else { break };
            let chunk = chunk.map_err(|e| self.net_error(e))?;
            let mut data: &[u8] = &chunk;
            if skip > 0 {
                let n = (data.len() as u64).min(skip) as usize;
                data = &data[n..];
                skip -= n as u64;
            }
            if data.is_empty() {
                continue;
            }
            out.write_all(data).await.map_err(Error::local)?;
            progress.add(data.len() as u64);
        }
        out.flush().await.map_err(Error::local)?;
        if skip > 0 {
            return Err(Error::protocol(i18n(
                "The file on the server is shorter than the part already downloaded.",
            )));
        }
        Ok(())
    }

    /// [`Backend::upload`]: a PUT of `p`, its body fed from `input`.
    pub(super) async fn put_file(
        &mut self,
        p: &str,
        offset: u64,
        input: AnyRead<'_>,
        size: u64,
        progress: &Progress,
    ) -> Result<()> {
        if offset > 0 {
            return Err(Error::unsupported(i18n(
                "WebDAV cannot resume an upload; the file has to be sent again from the start.",
            )));
        }
        progress.check()?;
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        let target = Self::target(&sp, false);
        let auth = self.authorization(&Method::PUT, &target);
        self.log_sent(&Method::PUT, &sp, &human_size(size));

        // The input is borrowed and a request body must be 'static, so the
        // body is the receiving end of a channel this function fills while
        // the request is in flight.
        let (tx, rx) = futures::channel::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
        let mut rb = self
            .client
            .put(self.url(&target))
            .header(reqwest::header::CONTENT_LENGTH, size)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream");
        if let Some(a) = auth {
            rb = rb.header(reqwest::header::AUTHORIZATION, a);
        }
        let send = rb.body(reqwest::Body::wrap_stream(rx)).send();
        let feed = feed(input, tx, size, progress, self.timeout);
        tokio::pin!(send);
        tokio::pin!(feed);
        let mut feed_done = false;
        let mut complete = false;
        // Servers may checksum or scan a large file before they answer.
        let answer_wait = (self.timeout * 3).max(Duration::from_secs(60));
        let result = loop {
            tokio::select! {
                // The feed first, so that a body fully handed over is
                // noticed before an answer that arrived at the same time.
                biased;
                f = &mut feed, if !feed_done => {
                    // A failed feed (cancelled, or the local file
                    // unreadable) ends the upload here; dropping the
                    // request aborts it.
                    complete = f?;
                    feed_done = true;
                }
                r = &mut send => break r,
                _ = tokio::time::sleep(answer_wait), if feed_done => return Err(timed_out()),
            }
        };
        let resp = result.map_err(|e| self.net_error(e))?;
        let status = resp.status();
        if status.is_success() {
            self.log_status(status, None);
            if !complete {
                // The server answered before taking the whole body.
                return Err(Error::protocol(i18n(
                    "The server answered before the whole file was sent.",
                )));
            }
            return Ok(());
        }
        let snippet = self.error_snippet(resp).await;
        self.log_status(status, Some(&snippet));
        let f = Failed { status, snippet };
        Err(match status.as_u16() {
            // A PUT under a missing folder.
            409 => Error::not_found(i18n_f(
                "The folder holding {path} does not exist on the server.",
                &[("path", &shown)],
            )),
            405 => Error::protocol(i18n_f(
                "{path} is a folder on the server.",
                &[("path", &shown)],
            )),
            _ => self.status_error(f, &shown),
        })
    }
}

/// Hand `input` to the upload body in chunks, counting progress. True once
/// all `size` bytes are handed over; false when the request ended first
/// (its result then says why). An error on cancel, on a local read error,
/// or when the server has not taken a chunk for the whole timeout.
async fn feed(
    input: AnyRead<'_>,
    mut tx: futures::channel::mpsc::Sender<std::io::Result<Vec<u8>>>,
    size: u64,
    progress: &Progress,
    timeout: Duration,
) -> Result<bool> {
    let mut sent = 0u64;
    while sent < size {
        progress.check()?;
        let want = (size - sent).min(CHUNK as u64) as usize;
        let mut buf = vec![0u8; want];
        let n = input.read(&mut buf).await.map_err(Error::local)?;
        if n == 0 {
            return Err(Error::new(
                ErrorKind::Local,
                i18n("The file got shorter while it was being uploaded."),
            ));
        }
        buf.truncate(n);
        match tokio::time::timeout(timeout, tx.send(Ok(buf))).await {
            Err(_) => return Err(timed_out()),
            Ok(Err(_)) => return Ok(false),
            Ok(Ok(())) => {}
        }
        sent += n as u64;
        progress.add(n as u64);
    }
    // The channel closing ends the body.
    Ok(true)
}

/// The first byte of a "bytes 100-999/1000" Content-Range.
fn content_range_start(v: &str) -> Option<u64> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    rest.split('-').next()?.trim().parse().ok()
}

/// A size for the console, in the decimal units GNOME shows.
fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if n < 1000 {
        return format!("{n} bytes");
    }
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_helpers() {
        assert_eq!(content_range_start("bytes 100-199/200"), Some(100));
        assert_eq!(content_range_start("bytes */200"), None);
        assert_eq!(human_size(999), "999 bytes");
        assert_eq!(human_size(1_200_000), "1.2 MB");
    }
}
