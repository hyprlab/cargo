//! Running one job: expanding it into steps, asking about files already
//! there, moving the bytes, reporting progress.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncSeekExt;
use tokio::sync::oneshot;

use super::plan::{self, Action};
use super::{emit, pool, Outcome, Request, TransferEvent, Work};
use crate::config::ConflictPolicy;
use crate::i18n::{i18n, ni18n_f};
use crate::remote::{self, local, path, Backend, Entry, Error, ErrorKind, Progress, Result};
use crate::runtime::{self, Prompt, UiEvent};

/// The counters the progress ticker reads.
#[derive(Default)]
pub(super) struct Meter {
    /// Bytes counted without being moved: skipped files, resumed parts.
    pub(super) credited: AtomicU64,
    pub(super) files_done: AtomicU32,
    pub(super) current: Mutex<String>,
}

/// What to do with one file that is already there.
#[derive(Clone)]
pub(super) enum Decision {
    Write { offset: u64 },
    WriteTo { dest: String, offset: u64 },
    Skip,
}

pub(super) struct Ctx {
    pub(super) policy: ConflictPolicy,
    pub(super) preserve_mtime: bool,
    pub(super) tolerance: i64,
    /// Listings of server folders seen, so a folder of files costs one
    /// listing, not a stat per file.
    pub(super) listings: HashMap<String, Vec<Entry>>,
    /// Server folders this job made: empty, nothing to ask about.
    pub(super) made: Vec<String>,
    /// What the file being moved was decided to do, kept for a retry.
    pub(super) last: Option<Decision>,
    /// Set for a retry after a dropped connection: the file is written
    /// again from the start where it was going, without asking again (the
    /// partial copy the first try left would look like a file in the way).
    pub(super) retry: Option<Decision>,
}

pub async fn run(id: u64, req: Request, progress: Progress) -> Outcome {
    let settings = crate::config::get();
    let skip = settings.skip_globs();
    let mut conn = match pool::take(&req.site).await {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(e.message),
    };
    let mut actions = match &req.work {
        Work::Copy { direction, items } => {
            plan::expand(conn.as_mut(), *direction, items, &skip).await
        }
        Work::Plan(a) => Ok(a.clone()),
        // Run by relay::run, never here.
        Work::Relay { .. } => Ok(Vec::new()),
    };
    // The listing failed on the network: once more, on a new connection.
    if let (Err(e), Work::Copy { direction, items }) = (&actions, &req.work) {
        if e.is_connection() {
            conn.disconnect().await;
            conn = match pool::connect(&req.site).await {
                Ok(c) => c,
                Err(e) => return Outcome::Failed(e.message),
            };
            actions = plan::expand(conn.as_mut(), *direction, items, &skip).await;
        }
    }
    let actions = match actions {
        Ok(a) => a,
        Err(e) => {
            conn.disconnect().await;
            return Outcome::Failed(e.message);
        }
    };
    let total: u64 = actions.iter().map(Action::bytes).sum();
    let files_total = actions.iter().filter(|a| a.is_file_copy()).count() as u32;
    let meter = Arc::new(Meter::default());
    let stop = Arc::new(AtomicBool::new(false));
    let ticker = runtime::spawn(tick(id, progress.clone(), meter.clone(), stop.clone(), total, files_total));

    let mut ctx = Ctx {
        policy: req.policy.unwrap_or(settings.conflict_policy),
        preserve_mtime: settings.preserve_mtime,
        tolerance: if req.site.protocol.is_ftp() { 60 } else { 2 },
        listings: HashMap::new(),
        made: Vec::new(),
        last: None,
        retry: None,
    };
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut cancelled = false;
    let mut dead = false;
    // Whether the connection ended on a step that went through: one that
    // failed partway is not handed to the next job.
    let mut clean = true;
    for action in &actions {
        if progress.cancelled() {
            cancelled = true;
            break;
        }
        if let Ok(mut c) = meter.current.lock() {
            *c = action.name();
        }
        let start_bytes = progress.bytes.load(Ordering::Relaxed);
        let start_credit = meter.credited.load(Ordering::Relaxed);
        ctx.last = None;
        let mut result = step(conn.as_mut(), action, &mut ctx, &progress, &meter).await;
        if matches!(&result, Err(e) if e.is_connection()) && !progress.cancelled() {
            // The connection dropped mid-file: once more, on a new one, and
            // the bytes already counted for this file are taken back.
            conn.disconnect().await;
            let moved = progress.bytes.load(Ordering::Relaxed) - start_bytes;
            progress.bytes.fetch_sub(moved, Ordering::Relaxed);
            meter.credited.store(start_credit, Ordering::Relaxed);
            ctx.retry = ctx.last.take().map(|d| match d {
                Decision::Write { .. } => Decision::Write { offset: 0 },
                Decision::WriteTo { dest, .. } => Decision::WriteTo { dest, offset: 0 },
                Decision::Skip => Decision::Skip,
            });
            match pool::connect(&req.site).await {
                Ok(c) => {
                    conn = c;
                    result = step(conn.as_mut(), action, &mut ctx, &progress, &meter).await;
                    ctx.retry = None;
                }
                Err(e) => {
                    result = Err(e);
                    dead = true;
                }
            }
        }
        if action.is_file_copy() {
            meter.files_done.fetch_add(1, Ordering::Relaxed);
        }
        clean = result.is_ok();
        match result {
            Ok(()) => {}
            Err(e) if e.kind == ErrorKind::Cancelled => {
                cancelled = true;
                break;
            }
            Err(e) => {
                errors.push((action.name(), e.message));
                if dead {
                    break;
                }
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = ticker.await;
    if !dead && !cancelled && clean {
        pool::give_back(&req.site, conn);
    } else {
        conn.disconnect().await;
    }
    if cancelled {
        return Outcome::Cancelled;
    }
    summarize(&errors, actions.len(), files_total)
}

/// The job's outcome from the steps that failed, as (name, reason).
pub(super) fn summarize(errors: &[(String, String)], steps: usize, files_total: u32) -> Outcome {
    match errors.len() {
        0 => Outcome::Done,
        n if n == steps.max(1) || files_total <= 1 => {
            let (name, msg) = &errors[0];
            Outcome::Failed(if steps > 1 {
                format!("{name}: {msg}")
            } else {
                msg.clone()
            })
        }
        n => {
            let (name, msg) = &errors[0];
            Outcome::Partial(ni18n_f(
                "{n} item failed. {name}: {reason}",
                "{n} items failed. First, {name}: {reason}",
                n as u32,
                &[("n", &n.to_string()), ("name", name), ("reason", msg)],
            ))
        }
    }
}

pub(super) async fn tick(
    id: u64,
    progress: Progress,
    meter: Arc<Meter>,
    stop: Arc<AtomicBool>,
    total: u64,
    files_total: u32,
) {
    let mut last = (Instant::now(), 0u64);
    let mut rate = 0.0f64;
    loop {
        let done_flag = stop.load(Ordering::Relaxed);
        let moved = progress.bytes.load(Ordering::Relaxed);
        let elapsed = last.0.elapsed().as_secs_f64();
        if elapsed > 0.05 {
            let now_rate = moved.saturating_sub(last.1) as f64 / elapsed;
            // A smoothed rate: the bar's time left would jump about otherwise.
            rate = if rate == 0.0 { now_rate } else { rate * 0.7 + now_rate * 0.3 };
            last = (Instant::now(), moved);
        }
        let done = moved + meter.credited.load(Ordering::Relaxed);
        emit(TransferEvent::Progress {
            id,
            done: done.min(total),
            total,
            rate,
            files_done: meter.files_done.load(Ordering::Relaxed),
            files_total,
            current: meter.current.lock().map(|c| c.clone()).unwrap_or_default(),
        });
        if done_flag {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

pub(super) async fn step(
    b: &mut dyn Backend,
    action: &Action,
    ctx: &mut Ctx,
    progress: &Progress,
    meter: &Meter,
) -> Result<()> {
    match action {
        Action::MkdirRemote(p) => {
            let parent = path::parent(p);
            let name = path::name(p).to_string();
            let listing = listing(b, &parent, ctx).await;
            if let Some(e) = listing.iter().find(|e| e.name == name) {
                if e.is_dir {
                    return Ok(());
                }
            }
            match b.mkdir(p).await {
                Ok(()) => {
                    ctx.made.push(p.clone());
                    ctx.listings.insert(p.clone(), Vec::new());
                    if let Some(l) = ctx.listings.get_mut(&parent) {
                        l.push(Entry { name, is_dir: true, ..Entry::default() });
                    }
                    Ok(())
                }
                // Made meanwhile, or the listing above was not to be had.
                Err(e) if b.stat(p).await.ok().flatten().is_some_and(|e| e.is_dir) => {
                    tracing::debug!("mkdir {p}: {e}, but it is there");
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        Action::MkdirLocal(p) => tokio::fs::create_dir_all(p).await.map_err(Error::local),
        Action::Upload { local, remote, size, mtime } => {
            upload(b, local, remote, *size, *mtime, ctx, progress, meter).await
        }
        Action::Download { remote, local, size, mtime } => {
            download(b, remote, local, *size, *mtime, ctx, progress, meter).await
        }
        Action::DeleteRemote { path, is_dir } => remote::remove_recursive(b, path, *is_dir).await,
        Action::DeleteLocal { path, is_dir } => {
            if *is_dir {
                tokio::fs::remove_dir_all(path).await
            } else {
                tokio::fs::remove_file(path).await
            }
            .map_err(Error::local)
        }
    }
}

pub(super) async fn listing(b: &mut dyn Backend, dir: &str, ctx: &mut Ctx) -> Vec<Entry> {
    if let Some(l) = ctx.listings.get(dir) {
        return l.clone();
    }
    let l = b.list(dir).await.unwrap_or_default();
    ctx.listings.insert(dir.to_string(), l.clone());
    l
}

#[allow(clippy::too_many_arguments)]
async fn upload(
    b: &mut dyn Backend,
    local: &Path,
    remote: &str,
    size: u64,
    mtime: Option<i64>,
    ctx: &mut Ctx,
    progress: &Progress,
    meter: &Meter,
) -> Result<()> {
    let parent = path::parent(remote);
    let name = path::name(remote).to_string();
    let existing = if ctx.made.contains(&parent) {
        None
    } else {
        listing(b, &parent, ctx).await.into_iter().find(|e| e.name == name)
    };
    let caps = b.caps();
    let decision = match (ctx.retry.take(), &existing) {
        (Some(d), _) => d,
        (None, Some(e)) if e.is_dir => {
            return Err(Error::protocol(i18n("A folder with that name is in the way.")))
        }
        (None, Some(e)) => {
            let taken = ctx_names(&ctx.listings, &parent);
            decide(ctx, &name, (i18n("This computer"), i18n("The server")), Some(size), mtime, e.size, e.modified, caps.resume_upload, |n| {
                free_name(n, &taken)
            })
            .await?
        }
        (None, None) => Decision::Write { offset: 0 },
    };
    ctx.last = Some(decision.clone());
    let (dest, offset) = match decision {
        Decision::Skip => {
            meter.credited.fetch_add(size, Ordering::Relaxed);
            return Ok(());
        }
        Decision::Write { offset } => (remote.to_string(), offset),
        Decision::WriteTo { dest, offset } => (path::join(&parent, &dest), offset),
    };
    let offset = offset.min(size);
    meter.credited.fetch_add(offset, Ordering::Relaxed);
    let mut f = tokio::fs::File::open(local).await.map_err(Error::local)?;
    if offset > 0 {
        f.seek(std::io::SeekFrom::Start(offset)).await.map_err(Error::local)?;
    }
    b.upload(&dest, offset, &mut f, size - offset, progress).await?;
    if ctx.preserve_mtime && caps.set_mtime {
        if let Some(t) = mtime {
            if let Err(e) = b.set_mtime(&dest, t).await {
                tracing::debug!("set_mtime {dest}: {e}");
            }
        }
    }
    if let Some(l) = ctx.listings.get_mut(&parent) {
        let dname = path::name(&dest).to_string();
        l.retain(|e| e.name != dname);
        l.push(Entry { name: dname, size: Some(size), modified: mtime, ..Entry::default() });
    }
    Ok(())
}

pub(super) fn ctx_names(listings: &HashMap<String, Vec<Entry>>, dir: &str) -> Vec<String> {
    listings
        .get(dir)
        .map(|l| l.iter().map(|e| e.name.clone()).collect())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn download(
    b: &mut dyn Backend,
    remote: &str,
    local: &Path,
    size: u64,
    mtime: Option<i64>,
    ctx: &mut Ctx,
    progress: &Progress,
    meter: &Meter,
) -> Result<()> {
    let name = path::name(remote).to_string();
    let existing = tokio::fs::metadata(local).await.ok();
    let dir = local.parent().map(Path::to_path_buf).unwrap_or_default();
    let decision = match (ctx.retry.take(), &existing) {
        (Some(d), _) => d,
        (None, Some(m)) if m.is_dir() => {
            return Err(Error::new(ErrorKind::Local, i18n("A folder with that name is in the way.")))
        }
        (None, Some(m)) => {
            let lm = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            let caps = b.caps();
            decide(ctx, &name, (i18n("The server"), i18n("This computer")), Some(size), mtime, Some(m.len()), lm, caps.resume_download, |n| {
                let taken: Vec<String> = std::fs::read_dir(&dir)
                    .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default();
                free_name(n, &taken)
            })
            .await?
        }
        (None, None) => Decision::Write { offset: 0 },
    };
    ctx.last = Some(decision.clone());
    let (dest, offset): (PathBuf, u64) = match decision {
        Decision::Skip => {
            meter.credited.fetch_add(size, Ordering::Relaxed);
            return Ok(());
        }
        Decision::Write { offset } => (local.to_path_buf(), offset),
        Decision::WriteTo { dest, offset } => (dir.join(dest), offset),
    };
    let offset = offset.min(size);
    meter.credited.fetch_add(offset, Ordering::Relaxed);
    let mut f = local::open_for_write(&dest, offset).await.map_err(Error::local)?;
    let result = b.download(remote, offset, &mut f, progress).await;
    drop(f);
    result?;
    if ctx.preserve_mtime {
        if let Some(t) = mtime {
            let _ = local::set_local_mtime(&dest, t);
        }
    }
    Ok(())
}

/// Settle what to do with a file already at the destination, asking the
/// user when the policy is Ask.
#[allow(clippy::too_many_arguments)]
pub(super) async fn decide(
    ctx: &mut Ctx,
    name: &str,
    places: (String, String),
    src_size: Option<u64>,
    src_mtime: Option<i64>,
    dst_size: Option<u64>,
    dst_mtime: Option<i64>,
    can_resume: bool,
    rename: impl FnOnce(&str) -> String,
) -> Result<Decision> {
    let mut policy = ctx.policy;
    if policy == ConflictPolicy::Ask {
        let (reply, rx) = oneshot::channel();
        runtime::emit(UiEvent::Prompt(Prompt::Conflict {
            name: name.to_string(),
            source_place: places.0,
            dest_place: places.1,
            source_size: src_size,
            source_mtime: src_mtime,
            dest_size: dst_size,
            dest_mtime: dst_mtime,
            reply,
        }));
        let (choice, all) = rx.await.map_err(|_| Error::cancelled())?;
        if choice == ConflictPolicy::Ask {
            return Err(Error::cancelled());
        }
        if all {
            ctx.policy = choice;
        }
        policy = choice;
    }
    let newer = match (src_mtime, dst_mtime) {
        (Some(s), Some(d)) => s > d + ctx.tolerance,
        _ => true,
    };
    Ok(match policy {
        ConflictPolicy::Ask | ConflictPolicy::Overwrite => Decision::Write { offset: 0 },
        ConflictPolicy::OverwriteIfNewer => {
            if newer {
                Decision::Write { offset: 0 }
            } else {
                Decision::Skip
            }
        }
        ConflictPolicy::OverwriteIfDifferent => {
            if src_size != dst_size || newer {
                Decision::Write { offset: 0 }
            } else {
                Decision::Skip
            }
        }
        ConflictPolicy::Resume => match (src_size, dst_size) {
            (Some(s), Some(d)) if d == s => Decision::Skip,
            (Some(s), Some(d)) if d < s && can_resume => Decision::Write { offset: d },
            _ => Decision::Write { offset: 0 },
        },
        ConflictPolicy::Rename => Decision::WriteTo { dest: rename(name), offset: 0 },
        ConflictPolicy::Skip => Decision::Skip,
    })
}

/// "name (2).ext", the first number not taken.
pub fn free_name(name: &str, taken: &[String]) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| !taken.iter().any(|t| t == c))
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::free_name;

    #[test]
    fn numbers_a_copy() {
        let taken = vec!["a.txt".to_string(), "a (2).txt".to_string()];
        assert_eq!(free_name("a.txt", &taken), "a (3).txt");
        assert_eq!(free_name(".env", &[]), ".env (2)");
        assert_eq!(free_name("dir", &[]), "dir (2)");
    }
}
