//! Uploads: one streamed PUT for a file up to 64 MiB, a multipart upload
//! above that.
//!
//! The input is a borrowed reader, which cannot become a reqwest body (a
//! body must own its data for the life of the request). So a small file
//! is fed through a channel whose receiving end is the body, with the
//! request and the feeding driven together; a large one is read a part at
//! a time into memory, which also lets a part be sent again.

use std::sync::Arc;

use futures::SinkExt;
use reqwest::Method;
use tokio::io::AsyncReadExt;

use super::client::{Call, Client};
use super::{human_size, xml};
use crate::i18n::{i18n, i18n_f};
use crate::remote::s3_sign;
use crate::remote::{AnyRead, Error, ErrorKind, Progress, Result};

/// Above this a file goes up in parts.
pub const MULTIPART_THRESHOLD: u64 = 64 * 1024 * 1024;

/// The usual part size. S3 allows at most 10,000 parts, so a file over
/// about 156 GiB gets larger ones.
const PART_SIZE: u64 = 16 * 1024 * 1024;
const MAX_PARTS: u64 = 10_000;

/// The part size for a file of `size` bytes: 16 MiB, or whole MiB enough
/// to stay within the part limit.
pub fn part_size(size: u64) -> u64 {
    const MIB: u64 = 1024 * 1024;
    let needed = size.div_ceil(MAX_PARTS).div_ceil(MIB) * MIB;
    needed.max(PART_SIZE)
}

pub async fn upload(
    c: &mut Client,
    bucket: &str,
    key: &str,
    input: AnyRead<'_>,
    size: u64,
    progress: &Progress,
) -> Result<()> {
    if size > MULTIPART_THRESHOLD {
        multipart(c, bucket, key, input, size, progress).await
    } else {
        single(c, bucket, key, input, size, progress).await
    }
}

fn file_changed() -> Error {
    Error::new(
        ErrorKind::Local,
        i18n("The file changed size while it was being uploaded."),
    )
}

/// One PUT, its body fed from `input` while the request runs.
async fn single(
    c: &mut Client,
    bucket: &str,
    key: &str,
    input: AnyRead<'_>,
    size: u64,
    progress: &Progress,
) -> Result<()> {
    // The body can only be sent once, so the bucket's region has to be
    // right the first time.
    c.ensure_region(bucket).await?;
    let (tx, rx) = futures::channel::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
    let call = Call::new(Method::PUT, Some(bucket), key)
        .stream(reqwest::Body::wrap_stream(rx), size, progress)
        .label(format!(
            "PUT {} ({})",
            s3_sign::encode_path(&format!("{bucket}/{key}")),
            human_size(size)
        ));

    let feed = async move {
        let mut tx = tx;
        let mut buf = vec![0u8; 256 * 1024];
        let mut sent = 0u64;
        while sent < size {
            if progress.cancelled() {
                // An error in the body stream makes the request give up.
                let _ = tx.send(Err(std::io::Error::other("cancelled"))).await;
                return Err(Error::cancelled());
            }
            let want = buf.len().min((size - sent) as usize);
            let n = match input.read(&mut buf[..want]).await {
                Ok(0) => {
                    let _ = tx.send(Err(std::io::Error::other("short file"))).await;
                    return Err(file_changed());
                }
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other("read failed"))).await;
                    return Err(Error::local(e));
                }
            };
            if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                // The request ended early (the server refused it); its
                // own result says why.
                return Ok(());
            }
            sent += n as u64;
            progress.add(n as u64);
        }
        Ok(())
    };
    let (sent, fed) = tokio::join!(c.send(call), feed);
    // A failure to feed (cancelled, unreadable file) explains a failed
    // request better than the request's own error does.
    fed?;
    sent.map(|_| ())
}

/// CreateMultipartUpload, the parts, CompleteMultipartUpload; the upload
/// is aborted if anything fails, so no half-made parts are left to be
/// billed for.
async fn multipart(
    c: &mut Client,
    bucket: &str,
    key: &str,
    input: AnyRead<'_>,
    size: u64,
    progress: &Progress,
) -> Result<()> {
    let text = c
        .send_text(Call::new(Method::POST, Some(bucket), key).query("uploads", ""))
        .await?;
    let upload_id = xml::parse_upload_id(&text)
        .ok_or_else(|| Error::protocol(i18n("The server did not start the multipart upload.")))?;
    let result = send_parts(c, bucket, key, &upload_id, input, size, progress).await;
    if let Err(e) = &result {
        c.console.info(i18n_f(
            "Abandoning the multipart upload: {error}",
            &[("error", &e.message)],
        ));
        let abort = Call::new(Method::DELETE, Some(bucket), key)
            .query("uploadId", &upload_id)
            .label(format!(
                "AbortMultipartUpload {}",
                s3_sign::encode_path(&format!("{bucket}/{key}"))
            ));
        if let Err(abort_err) = c.send(abort).await {
            tracing::debug!("abort failed: {abort_err}");
        }
    }
    result
}

async fn send_parts(
    c: &mut Client,
    bucket: &str,
    key: &str,
    upload_id: &str,
    input: AnyRead<'_>,
    size: u64,
    progress: &Progress,
) -> Result<()> {
    let part = part_size(size);
    let count = size.div_ceil(part);
    let mut etags = Vec::with_capacity(count as usize);
    for n in 1..=count {
        progress.check()?;
        let len = part.min(size - (n - 1) * part) as usize;
        let mut data = vec![0u8; len];
        input.read_exact(&mut data).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                file_changed()
            } else {
                Error::local(e)
            }
        })?;
        // Signing the part's hash has the server check it arrived intact.
        // Hashing 16 MiB takes tens of milliseconds, so off the async
        // threads.
        let (data, hash) = tokio::task::spawn_blocking(move || {
            let hash = s3_sign::sha256_hex(&data);
            (data, hash)
        })
        .await
        .map_err(|e| Error::protocol(e.to_string()))?;
        let call = Call::new(Method::PUT, Some(bucket), key)
            .query("partNumber", &n.to_string())
            .query("uploadId", upload_id)
            .part(Arc::new(data), hash, progress)
            .label(format!("UploadPart {n}/{count} ({})", human_size(len as u64)));
        let resp = c.send(call).await?;
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| Error::protocol(i18n("The server did not acknowledge an uploaded part.")))?;
        etags.push(etag);
    }
    progress.check()?;
    let complete = Call::new(Method::POST, Some(bucket), key)
        .query("uploadId", upload_id)
        .body(xml::complete_body(&etags).into_bytes())
        .label(format!(
            "CompleteMultipartUpload {} ({count} parts)",
            s3_sign::encode_path(&format!("{bucket}/{key}"))
        ));
    c.send_text(complete).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_parts_within_the_limit() {
        assert_eq!(part_size(100 * 1024 * 1024), PART_SIZE);
        let huge = 1024u64 * 1024 * 1024 * 1024; // 1 TiB
        let p = part_size(huge);
        assert!(huge.div_ceil(p) <= MAX_PARTS);
        assert_eq!(p % (1024 * 1024), 0);
    }
}
