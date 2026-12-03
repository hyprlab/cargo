//! File contents over SFTP, with many requests in flight.
//!
//! SFTP answers each read or write separately, so one request at a time
//! spends most of a transfer waiting on round trips. These loops keep a
//! queue of requests outstanding, as OpenSSH's sftp does.

use std::collections::VecDeque;

use futures::stream::{FuturesOrdered, StreamExt};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::{SftpHandle, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::remote::{AnyRead, AnyWrite, Progress};

/// Why a transfer stopped.
pub enum Fault {
    Remote(SftpError),
    Local(std::io::Error),
    Cancelled,
}

/// The largest read the reply to which fits the 256 KiB packets the SFTP
/// reader accepts, and what OpenSSH's server allows.
pub const MAX_CHUNK: u32 = 256 * 1024 - 1024;

/// How many requests to keep in flight for `chunk`-sized ones: about 8 MiB,
/// enough to fill a fast link with some latency.
pub fn depth(chunk: u32) -> usize {
    ((8 * 1024 * 1024) / chunk.max(1) as usize).clamp(16, 64)
}

/// Copy the remote file behind `handle`, from `offset` on, into `out`.
/// Returns the number of bytes copied.
pub async fn download(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    chunk: u32,
    out: AnyWrite<'_>,
    progress: &Progress,
) -> Result<u64, Fault> {
    let mut chunk = chunk.clamp(1, MAX_CHUNK);
    let depth = depth(chunk);
    let mut next = offset;
    let mut pos = offset;
    // The first read goes alone: a server that caps reads below what we
    // ask answers it short, and the rest are then asked at its size.
    let mut probing = true;
    let mut eof = false;
    let mut inflight = FuturesOrdered::new();
    loop {
        if progress.cancelled() {
            return Err(Fault::Cancelled);
        }
        let want = if probing { 1 } else { depth };
        while !eof && inflight.len() < want {
            let at = next;
            let len = chunk;
            inflight.push_back(async move { (at, sftp.read(handle.clone(), at, len).await) });
            next += chunk as u64;
        }
        let Some((at, reply)) = inflight.next().await else {
            break;
        };
        match reply {
            Ok(data) if data.data.is_empty() => eof = true,
            Ok(data) => {
                let n = data.data.len();
                out.write_all(&data.data).await.map_err(Fault::Local)?;
                progress.add(n as u64);
                pos = at + n as u64;
                if n < chunk as usize {
                    // Short: the end of the file is near, or the server reads
                    // less at a time. Ask again from the gap either way.
                    inflight = FuturesOrdered::new();
                    next = pos;
                    if probing {
                        chunk = n as u32;
                    }
                }
                probing = false;
            }
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => eof = true,
            Err(e) => return Err(Fault::Remote(e)),
        }
        if eof {
            // Whatever else is in flight is past the end too.
            break;
        }
    }
    out.flush().await.map_err(Fault::Local)?;
    Ok(pos - offset)
}

/// Read until `buf` is full or `input` ends.
async fn fill(
    input: &mut (dyn tokio::io::AsyncRead + Unpin + Send),
    buf: &mut [u8],
) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let got = input.read(&mut buf[n..]).await?;
        if got == 0 {
            break;
        }
        n += got;
    }
    Ok(n)
}

/// Write all of `input` to the remote file behind `handle`, from `offset`
/// on. Returns the number of bytes written.
pub async fn upload(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    chunk: u32,
    input: AnyRead<'_>,
    progress: &Progress,
) -> Result<u64, Fault> {
    let chunk = chunk.clamp(1, MAX_CHUNK);
    let depth = depth(chunk);
    let mut buf = vec![0u8; chunk as usize];
    let mut pending = VecDeque::with_capacity(depth);
    let mut pos = offset;
    loop {
        if progress.cancelled() {
            return Err(Fault::Cancelled);
        }
        let n = fill(&mut *input, &mut buf).await.map_err(Fault::Local)?;
        if n == 0 {
            break;
        }
        let ack = sftp
            .write_nowait(handle, pos, &buf[..n])
            .map_err(Fault::Remote)?;
        pending.push_back((n, ack));
        pos += n as u64;
        // Bytes count as moved once the server has them, not once queued.
        while pending.len() >= depth {
            if let Some((n, ack)) = pending.pop_front() {
                ack.await.map_err(Fault::Remote)?;
                progress.add(n as u64);
            }
        }
    }
    while let Some((n, ack)) = pending.pop_front() {
        ack.await.map_err(Fault::Remote)?;
        progress.add(n as u64);
    }
    Ok(pos - offset)
}

#[cfg(test)]
mod tests {
    use super::depth;

    #[test]
    fn depth_keeps_about_eight_mebibytes_in_flight() {
        assert_eq!(depth(256 * 1024), 32);
        assert_eq!(depth(32 * 1024), 64);
        assert_eq!(depth(4 * 1024 * 1024), 16);
    }
}
