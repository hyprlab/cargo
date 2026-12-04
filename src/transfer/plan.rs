//! What a job will do, file by file: folders expanded into everything in
//! them, and Synchronize's comparison of two folder trees.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{Direction, Item};
use crate::remote::{path, Backend, Entry, Result};

/// One step of a job.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    MkdirRemote(String),
    MkdirLocal(PathBuf),
    Upload {
        local: PathBuf,
        remote: String,
        size: u64,
        mtime: Option<i64>,
    },
    Download {
        remote: String,
        local: PathBuf,
        size: u64,
        mtime: Option<i64>,
    },
    DeleteRemote {
        path: String,
        is_dir: bool,
    },
    DeleteLocal {
        path: PathBuf,
        is_dir: bool,
    },
}

impl Action {
    /// Bytes this step moves.
    pub fn bytes(&self) -> u64 {
        match self {
            Action::Upload { size, .. } | Action::Download { size, .. } => *size,
            _ => 0,
        }
    }

    pub fn is_file_copy(&self) -> bool {
        matches!(self, Action::Upload { .. } | Action::Download { .. })
    }

    /// The name shown while it runs.
    pub fn name(&self) -> String {
        match self {
            Action::MkdirRemote(p) | Action::DeleteRemote { path: p, .. } => path::name(p).to_string(),
            Action::Upload { remote, .. } | Action::Download { remote, .. } => {
                path::name(remote).to_string()
            }
            Action::MkdirLocal(p) | Action::DeleteLocal { path: p, .. } => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

/// Whether a name matches one of the skip patterns.
pub fn skipped(name: &str, skip: &[glob::Pattern]) -> bool {
    skip.iter().any(|p| p.matches(name))
}

fn local_mtime(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// The files under a local folder, depth first, folders before what they
/// hold. Symlinked folders are not followed, so a link loop cannot run on.
/// A folder that cannot be read fails the walk: treated as empty, an
/// upload would report Done without its files, and Synchronize would
/// delete the server's copy of everything in it.
fn walk_local(
    root: &Path,
    remote_root: &str,
    skip: &[glob::Pattern],
    out: &mut Vec<Action>,
) -> std::io::Result<()> {
    let read = std::fs::read_dir(root)?;
    let mut entries: Vec<_> = read.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if skipped(&name, skip) {
            continue;
        }
        let link_meta = std::fs::symlink_metadata(e.path())?;
        let remote = path::join(remote_root, &name);
        if link_meta.is_dir() {
            out.push(Action::MkdirRemote(remote.clone()));
            walk_local(&e.path(), &remote, skip, out)?;
        } else if let Ok(meta) = std::fs::metadata(e.path()) {
            if meta.is_file() {
                out.push(Action::Upload {
                    local: e.path(),
                    remote,
                    size: meta.len(),
                    mtime: local_mtime(&meta),
                });
            }
        }
    }
    Ok(())
}

async fn walk_remote(
    b: &mut dyn Backend,
    root: &str,
    local_root: &Path,
    skip: &[glob::Pattern],
    out: &mut Vec<Action>,
) -> Result<()> {
    let mut entries = b.list(root).await?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for e in entries {
        if skipped(&e.name, skip) {
            continue;
        }
        let remote = path::join(root, &e.name);
        let local = local_root.join(&e.name);
        if e.is_dir {
            if e.is_link {
                // A linked folder can point back up the tree.
                continue;
            }
            out.push(Action::MkdirLocal(local.clone()));
            Box::pin(walk_remote(b, &remote, &local, skip, out)).await?;
        } else {
            out.push(Action::Download {
                remote,
                local,
                size: e.size.unwrap_or(0),
                mtime: e.modified,
            });
        }
    }
    Ok(())
}

/// The steps for copying `items` one way.
pub async fn expand(
    b: &mut dyn Backend,
    direction: Direction,
    items: &[Item],
    skip: &[glob::Pattern],
) -> Result<Vec<Action>> {
    let mut out = Vec::new();
    for item in items {
        match direction {
            Direction::Upload => {
                if item.is_dir {
                    out.push(Action::MkdirRemote(item.remote.clone()));
                    let local = item.local.clone();
                    let remote = item.remote.clone();
                    let skip = skip.to_vec();
                    let more = tokio::task::spawn_blocking(move || {
                        let mut v = Vec::new();
                        walk_local(&local, &remote, &skip, &mut v).map(|_| v)
                    })
                    .await
                    .map_err(|e| crate::remote::Error::new(crate::remote::ErrorKind::Local, e.to_string()))?
                    .map_err(crate::remote::Error::local)?;
                    out.extend(more);
                } else {
                    let meta = tokio::fs::metadata(&item.local)
                        .await
                        .map_err(crate::remote::Error::local)?;
                    out.push(Action::Upload {
                        local: item.local.clone(),
                        remote: item.remote.clone(),
                        size: meta.len(),
                        mtime: local_mtime(&meta),
                    });
                }
            }
            Direction::Download => {
                if item.is_dir {
                    out.push(Action::MkdirLocal(item.local.clone()));
                    walk_remote(b, &item.remote, &item.local, skip, &mut out).await?;
                } else {
                    let e = b.stat(&item.remote).await?;
                    out.push(Action::Download {
                        remote: item.remote.clone(),
                        local: item.local.clone(),
                        size: e.as_ref().and_then(|e| e.size).unwrap_or(0),
                        mtime: e.and_then(|e| e.modified),
                    });
                }
            }
            Direction::Sync | Direction::Relay => {}
        }
    }
    Ok(out)
}

/// Which way Synchronize copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncDirection {
    /// The server is made to match this computer.
    Upload,
    /// This computer is made to match the server.
    Download,
}

/// When a file present on both sides is copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncCompare {
    /// The source is newer, or the sizes differ.
    NewerOrDifferentSize,
    SizeOnly,
    Always,
}

#[derive(Clone, Debug)]
pub struct SyncOptions {
    pub direction: SyncDirection,
    pub compare: SyncCompare,
    /// Delete what the destination holds and the source does not.
    pub delete_orphans: bool,
    pub skip: Vec<glob::Pattern>,
    /// Seconds two dates may differ by and still count as the same: FTP
    /// listings without MLSD only give minutes.
    pub tolerance: i64,
}

/// One side of a comparison: a file's size and date, or a folder.
#[derive(Clone, Debug)]
struct Node {
    is_dir: bool,
    size: u64,
    mtime: Option<i64>,
}

fn local_tree(root: &Path, skip: &[glob::Pattern]) -> std::io::Result<HashMap<String, Node>> {
    fn walk(dir: &Path, rel: &str, skip: &[glob::Pattern], out: &mut HashMap<String, Node>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if skipped(&name, skip) {
                continue;
            }
            let lm = std::fs::symlink_metadata(e.path())?;
            let key = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if lm.is_dir() {
                out.insert(key.clone(), Node { is_dir: true, size: 0, mtime: None });
                walk(&e.path(), &key, skip, out)?;
            } else if let Ok(m) = std::fs::metadata(e.path()) {
                if m.is_file() {
                    out.insert(key, Node { is_dir: false, size: m.len(), mtime: local_mtime(&m) });
                }
            }
        }
        Ok(())
    }
    let mut out = HashMap::new();
    walk(root, "", skip, &mut out)?;
    Ok(out)
}

async fn remote_tree(
    b: &mut dyn Backend,
    root: &str,
    skip: &[glob::Pattern],
) -> Result<HashMap<String, Node>> {
    let mut out = HashMap::new();
    let mut stack = vec![(root.to_string(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries: Vec<Entry> = b.list(&dir).await?;
        for e in entries {
            if skipped(&e.name, skip) {
                continue;
            }
            let key = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
            if e.is_dir {
                if e.is_link {
                    continue;
                }
                out.insert(key.clone(), Node { is_dir: true, size: 0, mtime: None });
                stack.push((path::join(&dir, &e.name), key));
            } else {
                out.insert(key, Node { is_dir: false, size: e.size.unwrap_or(0), mtime: e.modified });
            }
        }
    }
    Ok(out)
}

fn wants_copy(src: &Node, dst: &Node, o: &SyncOptions) -> bool {
    match o.compare {
        SyncCompare::Always => true,
        SyncCompare::SizeOnly => src.size != dst.size,
        SyncCompare::NewerOrDifferentSize => {
            src.size != dst.size
                || match (src.mtime, dst.mtime) {
                    (Some(s), Some(d)) => s > d + o.tolerance,
                    _ => false,
                }
        }
    }
}

/// Compare a local folder and a server folder and list what would make the
/// destination match the source.
pub async fn sync_plan(
    b: &mut dyn Backend,
    local_root: &Path,
    remote_root: &str,
    o: &SyncOptions,
) -> Result<Vec<Action>> {
    let local = {
        let root = local_root.to_path_buf();
        let skip = o.skip.clone();
        tokio::task::spawn_blocking(move || local_tree(&root, &skip))
            .await
            .map_err(|e| crate::remote::Error::new(crate::remote::ErrorKind::Local, e.to_string()))?
            .map_err(crate::remote::Error::local)?
    };
    let remote = remote_tree(b, remote_root, &o.skip).await?;
    let (src, dst) = match o.direction {
        SyncDirection::Upload => (&local, &remote),
        SyncDirection::Download => (&remote, &local),
    };
    let mut keys: Vec<&String> = src.keys().collect();
    // Parents before children: a folder is made before what goes in it.
    keys.sort();
    let mut out = Vec::new();
    for key in keys {
        let s = &src[key];
        let lp = local_root.join(key);
        let rp = path::join(remote_root, key);
        match (dst.get(key), s.is_dir) {
            (None, true) => out.push(match o.direction {
                SyncDirection::Upload => Action::MkdirRemote(rp),
                SyncDirection::Download => Action::MkdirLocal(lp),
            }),
            (Some(d), true) if !d.is_dir => {}
            (Some(_), true) => {}
            (d, false) => {
                if d.is_none_or(|d| !d.is_dir && wants_copy(s, d, o)) {
                    out.push(match o.direction {
                        SyncDirection::Upload => Action::Upload {
                            local: lp,
                            remote: rp,
                            size: s.size,
                            mtime: s.mtime,
                        },
                        SyncDirection::Download => Action::Download {
                            remote: rp,
                            local: lp,
                            size: s.size,
                            mtime: s.mtime,
                        },
                    });
                }
            }
        }
    }
    if o.delete_orphans {
        let mut orphans: Vec<&String> = dst.keys().filter(|k| !src.contains_key(*k)).collect();
        // Children before parents, and only the top of a deleted tree.
        orphans.sort();
        let mut tops: Vec<&String> = Vec::new();
        for k in orphans {
            if !tops.iter().any(|t| k.starts_with(&format!("{t}/"))) {
                tops.push(k);
            }
        }
        for k in tops {
            let is_dir = dst[k].is_dir;
            out.push(match o.direction {
                SyncDirection::Upload => Action::DeleteRemote {
                    path: path::join(remote_root, k),
                    is_dir,
                },
                SyncDirection::Download => Action::DeleteLocal {
                    path: local_root.join(k),
                    is_dir,
                },
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(size: u64, mtime: i64) -> Node {
        Node { is_dir: false, size, mtime: Some(mtime) }
    }

    #[test]
    fn compares_by_size_and_date() {
        let o = SyncOptions {
            direction: SyncDirection::Upload,
            compare: SyncCompare::NewerOrDifferentSize,
            delete_orphans: false,
            skip: vec![],
            tolerance: 60,
        };
        assert!(wants_copy(&n(10, 0), &n(11, 0), &o));
        assert!(!wants_copy(&n(10, 100), &n(10, 90), &o));
        assert!(wants_copy(&n(10, 1000), &n(10, 10), &o));
        assert!(!wants_copy(&n(10, 10), &n(10, 1000), &o));
    }

    #[test]
    fn plans_a_local_tree() {
        let dir = std::env::temp_dir().join(format!("cargo-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/f.txt"), "hi").unwrap();
        std::fs::write(dir.join("a/.DS_Store"), "x").unwrap();
        let mut out = Vec::new();
        let skip = vec![glob::Pattern::new(".DS_Store").unwrap()];
        walk_local(&dir, "/r", &skip, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], Action::MkdirRemote("/r/a".into()));
        assert_eq!(out[1], Action::MkdirRemote("/r/a/b".into()));
        assert!(matches!(&out[2], Action::Upload { remote, size: 2, .. } if remote == "/r/a/b/f.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
