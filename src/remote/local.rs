//! The local disk, behind the same trait as the servers, so the left pane
//! is a pane like any other.

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;

use super::{AnyRead, AnyWrite, Backend, Caps, Entry, Error, Progress, Result};

pub struct LocalBackend;

pub fn entry_from_meta(name: String, meta: &std::fs::Metadata, link: Option<&std::fs::Metadata>) -> Entry {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    Entry {
        name,
        is_dir: meta.is_dir(),
        is_link: link.is_some_and(|l| l.file_type().is_symlink()),
        size: (!meta.is_dir()).then_some(meta.len()),
        modified,
        permissions: Some(meta.permissions().mode() & 0o7777),
        owner: None,
        group: None,
        link_target: None,
    }
}

/// The entry for a path on disk, following a symlink to what it points at
/// (and saying it was one).
pub async fn stat_path(path: &std::path::Path) -> std::io::Result<Entry> {
    let link = tokio::fs::symlink_metadata(path).await?;
    let meta = if link.file_type().is_symlink() {
        tokio::fs::metadata(path).await.unwrap_or_else(|_| link.clone())
    } else {
        link.clone()
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".into());
    let mut e = entry_from_meta(name, &meta, Some(&link));
    if e.is_link {
        e.link_target = tokio::fs::read_link(path)
            .await
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
    }
    Ok(e)
}

#[async_trait]
impl Backend for LocalBackend {
    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            set_mtime: true,
            resume_download: true,
            resume_upload: true,
            real_folders: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok(crate::paths::home().to_string_lossy().into_owned())
    }

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let mut dir = tokio::fs::read_dir(path).await.map_err(Error::local)?;
        let mut out = Vec::new();
        while let Some(item) = dir.next_entry().await.map_err(Error::local)? {
            match stat_path(&item.path()).await {
                Ok(e) => out.push(e),
                Err(e) => tracing::debug!("skipping {:?}: {e}", item.path()),
            }
        }
        Ok(out)
    }

    async fn stat(&mut self, path: &str) -> Result<Option<Entry>> {
        match stat_path(std::path::Path::new(path)).await {
            Ok(e) => Ok(Some(e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::local(e)),
        }
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        tokio::fs::create_dir(path).await.map_err(Error::local)
    }

    async fn remove_file(&mut self, path: &str) -> Result<()> {
        tokio::fs::remove_file(path).await.map_err(Error::local)
    }

    async fn remove_dir(&mut self, path: &str) -> Result<()> {
        tokio::fs::remove_dir(path).await.map_err(Error::local)
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        if tokio::fs::symlink_metadata(to).await.is_ok() {
            return Err(Error::new(
                super::ErrorKind::Local,
                crate::i18n::i18n("An item with that name already exists."),
            ));
        }
        tokio::fs::rename(from, to).await.map_err(Error::local)
    }

    async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .await
            .map_err(Error::local)
    }

    async fn set_mtime(&mut self, path: &str, mtime: i64) -> Result<()> {
        set_local_mtime(std::path::Path::new(path), mtime).map_err(Error::local)
    }

    async fn download(&mut self, path: &str, offset: u64, out: AnyWrite<'_>, progress: &Progress) -> Result<()> {
        use tokio::io::AsyncSeekExt;
        let mut f = tokio::fs::File::open(path).await.map_err(Error::local)?;
        f.seek(std::io::SeekFrom::Start(offset)).await.map_err(Error::local)?;
        super::copy_counted(&mut f, out, progress).await.map(|_| ())
    }

    async fn upload(&mut self, path: &str, offset: u64, input: AnyRead<'_>, _size: u64, progress: &Progress) -> Result<()> {
        let mut f = open_for_write(std::path::Path::new(path), offset).await.map_err(Error::local)?;
        super::copy_counted(input, &mut f, progress).await.map(|_| ())
    }

    async fn disconnect(&mut self) {}
}

/// Open a local file to write, from `offset` on (appending a resumed
/// transfer) or from scratch.
pub async fn open_for_write(path: &std::path::Path, offset: u64) -> std::io::Result<tokio::fs::File> {
    use tokio::io::AsyncSeekExt;
    if offset == 0 {
        return tokio::fs::File::create(path).await;
    }
    let mut f = tokio::fs::OpenOptions::new().write(true).open(path).await?;
    f.set_len(offset).await?;
    f.seek(std::io::SeekFrom::Start(offset)).await?;
    Ok(f)
}

pub fn set_local_mtime(path: &std::path::Path, mtime: i64) -> std::io::Result<()> {
    let t = UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64);
    let f = std::fs::OpenOptions::new().write(true).open(path)?;
    f.set_modified(t)
}
