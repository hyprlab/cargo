//! Copying from one server to another. Each file is read from the first
//! server and written to the second as it arrives, through a pipe in
//! memory: nothing lands on this computer's disk, and the two servers need
//! not reach each other.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use super::job::{ctx_names, decide, free_name, listing, step, summarize, tick, Ctx, Decision, Meter};
use super::plan::{skipped, Action};
use super::{pool, Outcome, RelayItem, Request, Work};
use crate::i18n::i18n;
use crate::remote::{path, Backend, Entry, Error, ErrorKind, Progress, Result};
use crate::runtime;
use crate::sites::Site;

/// One step of a copy between servers.
#[derive(Clone, Debug)]
enum Step {
    Mkdir(String),
    Copy { from: String, to: String, size: u64, mtime: Option<i64> },
}

impl Step {
    fn name(&self) -> String {
        match self {
            Step::Mkdir(p) => path::name(p).to_string(),
            Step::Copy { from, .. } => path::name(from).to_string(),
        }
    }
    fn bytes(&self) -> u64 {
        match self {
            Step::Copy { size, .. } => *size,
            Step::Mkdir(_) => 0,
        }
    }
}

/// How big a file on the source is: the listing's word, or a stat when the
/// listing gave none (the destination has to be told the size up front).
async fn size_of(src: &mut dyn Backend, p: &str, e: &Entry) -> Result<(u64, Option<i64>)> {
    if let Some(size) = e.size {
        return Ok((size, e.modified));
    }
    let st = src.stat(p).await?;
    Ok((st.as_ref().and_then(|e| e.size).unwrap_or(0), st.and_then(|e| e.modified).or(e.modified)))
}

async fn walk(src: &mut dyn Backend, from: &str, to: &str, skip: &[glob::Pattern], out: &mut Vec<Step>) -> Result<()> {
    let mut entries = src.list(from).await?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for e in entries {
        if skipped(&e.name, skip) {
            continue;
        }
        let (f, t) = (path::join(from, &e.name), path::join(to, &e.name));
        if e.is_dir {
            if e.is_link {
                // A linked folder can point back up the tree.
                continue;
            }
            out.push(Step::Mkdir(t.clone()));
            Box::pin(walk(src, &f, &t, skip, out)).await?;
        } else {
            let (size, mtime) = size_of(src, &f, &e).await?;
            out.push(Step::Copy { from: f, to: t, size, mtime });
        }
    }
    Ok(())
}

async fn expand(src: &mut dyn Backend, items: &[RelayItem], skip: &[glob::Pattern]) -> Result<Vec<Step>> {
    let mut out = Vec::new();
    for item in items {
        if item.is_dir {
            out.push(Step::Mkdir(item.to.clone()));
            walk(src, &item.from, &item.to, skip, &mut out).await?;
        } else {
            let e = src.stat(&item.from).await?.unwrap_or_default();
            out.push(Step::Copy {
                from: item.from.clone(),
                to: item.to.clone(),
                size: e.size.unwrap_or(0),
                mtime: e.modified,
            });
        }
    }
    Ok(out)
}

/// Both connections, opened again after one dropped.
async fn reconnect(from: &Site, to: &Site) -> Result<(Box<dyn Backend>, Box<dyn Backend>)> {
    let src = pool::connect(from).await?;
    match pool::connect(to).await {
        Ok(dst) => Ok((src, dst)),
        Err(e) => {
            let mut src = src;
            src.disconnect().await;
            Err(e)
        }
    }
}

pub async fn run(id: u64, req: Request, progress: Progress) -> Outcome {
    let Work::Relay { from, items } = &req.work else {
        return Outcome::Failed(String::new());
    };
    let settings = crate::config::get();
    let skip = settings.skip_globs();
    let mut src = match pool::take(from).await {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(e.message),
    };
    let mut dst = match pool::take(&req.site).await {
        Ok(c) => c,
        Err(e) => {
            pool::give_back(from, src);
            return Outcome::Failed(e.message);
        }
    };
    let steps = match expand(src.as_mut(), items, &skip).await {
        Ok(s) => s,
        Err(e) => {
            src.disconnect().await;
            pool::give_back(&req.site, dst);
            return Outcome::Failed(e.message);
        }
    };
    let total: u64 = steps.iter().map(Step::bytes).sum();
    let files_total = steps.iter().filter(|s| matches!(s, Step::Copy { .. })).count() as u32;
    let meter = Arc::new(Meter::default());
    let stop = Arc::new(AtomicBool::new(false));
    let ticker = runtime::spawn(tick(id, progress.clone(), meter.clone(), stop.clone(), total, files_total));

    let mut ctx = Ctx {
        policy: req.policy.unwrap_or(settings.conflict_policy),
        preserve_mtime: settings.preserve_mtime,
        tolerance: if from.protocol.is_ftp() || req.site.protocol.is_ftp() { 60 } else { 2 },
        listings: Default::default(),
        made: Vec::new(),
        last: None,
        retry: None,
    };
    let places = (from.display_name(), req.site.display_name());
    let mut errors: Vec<(String, String)> = Vec::new();
    let (mut cancelled, mut dead, mut clean) = (false, false, true);
    for s in &steps {
        if progress.cancelled() {
            cancelled = true;
            break;
        }
        if let Ok(mut c) = meter.current.lock() {
            *c = s.name();
        }
        let start_bytes = progress.bytes.load(Ordering::Relaxed);
        let start_credit = meter.credited.load(Ordering::Relaxed);
        ctx.last = None;
        let mut result = one(src.as_mut(), dst.as_mut(), s, &mut ctx, &places, &progress, &meter).await;
        if matches!(&result, Err(e) if e.is_connection()) && !progress.cancelled() {
            // Either side dropped mid-file: both again, and this file from
            // the start, without asking a second time.
            src.disconnect().await;
            dst.disconnect().await;
            let moved = progress.bytes.load(Ordering::Relaxed) - start_bytes;
            progress.bytes.fetch_sub(moved, Ordering::Relaxed);
            meter.credited.store(start_credit, Ordering::Relaxed);
            ctx.retry = ctx.last.take().map(|d| match d {
                Decision::Write { .. } => Decision::Write { offset: 0 },
                Decision::WriteTo { dest, .. } => Decision::WriteTo { dest, offset: 0 },
                Decision::Skip => Decision::Skip,
            });
            match reconnect(from, &req.site).await {
                Ok((a, b)) => {
                    (src, dst) = (a, b);
                    result = one(src.as_mut(), dst.as_mut(), s, &mut ctx, &places, &progress, &meter).await;
                    ctx.retry = None;
                }
                Err(e) => {
                    result = Err(e);
                    dead = true;
                }
            }
        }
        if matches!(s, Step::Copy { .. }) {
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
                errors.push((s.name(), e.message));
                if dead {
                    break;
                }
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = ticker.await;
    if !dead && !cancelled && clean {
        pool::give_back(from, src);
        pool::give_back(&req.site, dst);
    } else if !dead {
        src.disconnect().await;
        dst.disconnect().await;
    }
    if cancelled {
        return Outcome::Cancelled;
    }
    summarize(&errors, steps.len(), files_total)
}

#[allow(clippy::too_many_arguments)]
async fn one(
    src: &mut dyn Backend,
    dst: &mut dyn Backend,
    s: &Step,
    ctx: &mut Ctx,
    places: &(String, String),
    progress: &Progress,
    meter: &Meter,
) -> Result<()> {
    match s {
        Step::Mkdir(p) => step(dst, &Action::MkdirRemote(p.clone()), ctx, progress, meter).await,
        Step::Copy { from, to, size, mtime } => {
            copy(src, dst, from, to, *size, *mtime, ctx, places, progress, meter).await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn copy(
    src: &mut dyn Backend,
    dst: &mut dyn Backend,
    from: &str,
    to: &str,
    size: u64,
    mtime: Option<i64>,
    ctx: &mut Ctx,
    places: &(String, String),
    progress: &Progress,
    meter: &Meter,
) -> Result<()> {
    let parent = path::parent(to);
    let name = path::name(to).to_string();
    let existing = if ctx.made.contains(&parent) {
        None
    } else {
        listing(dst, &parent, ctx).await.into_iter().find(|e| e.name == name)
    };
    // Resuming needs both ends: a read from the offset and an append there.
    let can_resume = dst.caps().resume_upload && src.caps().resume_download;
    let decision = match (ctx.retry.take(), &existing) {
        (Some(d), _) => d,
        (None, Some(e)) if e.is_dir => return Err(Error::protocol(i18n("A folder with that name is in the way."))),
        (None, Some(e)) => {
            let taken = ctx_names(&ctx.listings, &parent);
            decide(ctx, &name, places.clone(), Some(size), mtime, e.size, e.modified, can_resume, |n| {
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
        Decision::Write { offset } => (to.to_string(), offset),
        Decision::WriteTo { dest, offset } => (path::join(&parent, &dest), offset),
    };
    let offset = offset.min(size);
    meter.credited.fetch_add(offset, Ordering::Relaxed);
    pipe(src, dst, from, &dest, offset, size - offset, progress).await?;
    if ctx.preserve_mtime && dst.caps().set_mtime {
        if let Some(t) = mtime {
            if let Err(e) = dst.set_mtime(&dest, t).await {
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

/// Read `from` on one server into `to` on the other, both at once.
async fn pipe(
    src: &mut dyn Backend,
    dst: &mut dyn Backend,
    from: &str,
    to: &str,
    offset: u64,
    len: u64,
    progress: &Progress,
) -> Result<()> {
    let (mut w, mut r) = tokio::io::duplex(256 * 1024);
    // The bytes count once, as they are written; the read shares only the
    // cancel switch.
    let quiet = Progress { bytes: Arc::new(AtomicU64::new(0)), cancel: progress.cancel.clone() };
    // Which end failed first. When one end fails the pipe closes and the
    // other fails too, saying only that: the first error is the real one.
    let first = AtomicU8::new(0);
    let read = async {
        let res = src.download(from, offset, &mut w, &quiet).await;
        if res.is_err() {
            let _ = first.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
        }
        drop(w);
        res
    };
    let write = async {
        let res = dst.upload(to, offset, &mut r, len, progress).await;
        if res.is_err() {
            let _ = first.compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst);
        }
        drop(r);
        res
    };
    let (a, b) = tokio::join!(read, write);
    match (a, b) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
        (Err(a), Err(b)) => {
            if a.kind == ErrorKind::Cancelled || b.kind == ErrorKind::Cancelled {
                Err(Error::cancelled())
            } else if first.load(Ordering::SeqCst) == 2 {
                Err(b)
            } else {
                Err(a)
            }
        }
    }
}
