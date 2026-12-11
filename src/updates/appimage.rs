//! AppImage: the bundle replaces itself. The address of its channel's
//! newest zsync file is built into it (tools/build-appimage.sh); that
//! file's header names the newest bundle, its length and its SHA-1, so a
//! bundle whose own SHA-1 differs is out of date. The new one is
//! downloaded beside the old, checked against the header and renamed over
//! it, and the restart helper starts whatever is at the bundle's path.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha1::{Digest as _, Sha1};
use tokio::io::AsyncWriteExt;

/// What a zsync header says about the newest bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub url: String,
    pub sha1: String,
    pub length: u64,
}

/// The channel's zsync file, as tools/build-appimage.sh writes it into the
/// bundle. Kept in step with that script.
fn zsync_url() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(feature = "beta") {
        format!("{}/download/beta/Cargo-Beta-{arch}.AppImage.zsync", super::SITE)
    } else {
        format!("{}/download/Cargo-{arch}.AppImage.zsync", super::SITE)
    }
}

/// The newest bundle on the channel, when it is not the one running.
pub(super) async fn newer_bundle(running: &Path) -> Result<Option<Bundle>, String> {
    let url = zsync_url();
    // The header is a few hundred bytes; the block checksums after it are
    // not needed for a whole download.
    let head = super::fetch(&url, 8192).await?;
    let bundle = parse_header(&String::from_utf8_lossy(&head)).ok_or_else(|| format!("{url}: not a zsync file"))?;
    let path = running.to_path_buf();
    let own = tokio::task::spawn_blocking(move || file_sha1(&path)).await.map_err(|e| e.to_string())??;
    Ok((own != bundle.sha1).then_some(bundle))
}

/// The fields of a zsync header that a whole download needs. The header
/// ends at the first empty line.
fn parse_header(text: &str) -> Option<Bundle> {
    let mut url = None;
    let mut sha1 = None;
    let mut length = None;
    for line in text.lines() {
        if line.is_empty() {
            break;
        }
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        match key {
            "URL" => url = Some(value.trim().to_string()),
            "SHA-1" => sha1 = Some(value.trim().to_ascii_lowercase()),
            "Length" => length = value.trim().parse().ok(),
            _ => {}
        }
    }
    let url = url.filter(|u| u.starts_with("https://"))?;
    Some(Bundle { url, sha1: sha1?, length: length? })
}

/// The running bundle's SHA-1, remembered for as long as the file is
/// unchanged: a daily check need not read the whole bundle each time.
fn file_sha1(path: &Path) -> Result<String, String> {
    use std::sync::Mutex;
    type Seen = (PathBuf, u64, std::time::SystemTime, String);
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let modified = meta.modified().map_err(|e| e.to_string())?;
    if let Some((p, len, m, sum)) = SEEN.lock().ok().and_then(|s| s.clone()) {
        if p == path && len == meta.len() && m == modified {
            return Ok(sum);
        }
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha1::new();
    std::io::copy(&mut file, &mut hasher).map_err(|e| e.to_string())?;
    let sum = hex::encode(hasher.finalize());
    if let Ok(mut seen) = SEEN.lock() {
        *seen = Some((path.to_path_buf(), meta.len(), modified, sum.clone()));
    }
    Ok(sum)
}

/// The new bundle's temporary name: beside the old one, so the rename
/// over it stays on one file system, and hidden from a file manager.
fn part_path(bundle: &Path) -> Option<PathBuf> {
    let name = bundle.file_name()?.to_string_lossy();
    Some(bundle.with_file_name(format!(".{name}.update")))
}

/// Download `new` and put it in place of `running`. `progress` gets the
/// share done, 0 to 100, each time it moves; `cancel` stops the download
/// and leaves the old bundle as it was.
pub(super) async fn install(
    running: &Path,
    new: &Bundle,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u32),
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let part = part_path(running).ok_or("The AppImage has no file name.")?;
    let mut result = download(&part, new, cancel, &mut progress).await;
    if result.is_ok() {
        // The old bundle's mode, so an AppImage someone made executable for
        // their user alone stays that way.
        let mode = std::fs::metadata(running).map_or(0o755, |m| m.permissions().mode() | 0o100);
        result = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(mode))
            .and_then(|()| std::fs::rename(&part, running))
            .map_err(|e| e.to_string());
    }
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

async fn download(part: &Path, new: &Bundle, cancel: &AtomicBool, progress: &mut impl FnMut(u32)) -> Result<(), String> {
    let mut out = tokio::fs::File::create(part).await.map_err(|e| {
        let dir = part.parent().unwrap_or(Path::new("/"));
        format!("{}: {e}", dir.display())
    })?;
    let mut resp = super::download_client()
        .get(&new.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("{}: {e}", new.url))?;
    let mut hasher = Sha1::new();
    let mut done: u64 = 0;
    let mut shown = u32::MAX;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        done += chunk.len() as u64;
        if done > new.length {
            break;
        }
        hasher.update(&chunk);
        out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        let share = (done * 100 / new.length.max(1)) as u32;
        if share != shown {
            shown = share;
            progress(share);
        }
    }
    out.sync_all().await.map_err(|e| e.to_string())?;
    if done != new.length || hex::encode(hasher.finalize()) != new.sha1 {
        return Err("The download does not match the published AppImage.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_gives_the_bundle_and_stops_at_the_blank_line() {
        let header = "zsync: 0.6.2\nFilename: Cargo-x86_64.AppImage\n\
                      MTime: Wed, 09 Dec 2026 20:42:10 +0000\nBlocksize: 2048\n\
                      Length: 35975346\nHash-Lengths: 2,2,5\n\
                      URL: https://cargo.hyprlab.co/appimage/65/Cargo-x86_64.AppImage\n\
                      SHA-1: 25FDC68D07CD06E3AE3C9D2847C8CAC8D9A15D30\n\nURL: https://elsewhere\n";
        assert_eq!(
            parse_header(header),
            Some(Bundle {
                url: "https://cargo.hyprlab.co/appimage/65/Cargo-x86_64.AppImage".into(),
                sha1: "25fdc68d07cd06e3ae3c9d2847c8cac8d9a15d30".into(),
                length: 35_975_346,
            })
        );
        assert_eq!(parse_header("zsync: 0.6.2\nURL: http://plain\n"), None);
    }

    #[test]
    fn a_failed_download_leaves_the_bundle_as_it_was() {
        let dir = std::env::temp_dir().join(format!("cargo-ftp-appimage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle = dir.join("Cargo-x86_64.AppImage");
        std::fs::write(&bundle, b"old").unwrap();
        let part = part_path(&bundle).unwrap();
        assert_eq!(part.file_name().unwrap(), ".Cargo-x86_64.AppImage.update");
        let wrong = Bundle { url: "https://127.0.0.1:9/none".into(), sha1: "0".into(), length: 3 };
        let result = crate::runtime::rt().block_on(install(&bundle, &wrong, &AtomicBool::new(false), |_| {}));
        assert!(result.is_err());
        assert_eq!(std::fs::read(&bundle).unwrap(), b"old");
        assert!(!part.exists());
        assert_eq!(file_sha1(&bundle).unwrap(), hex::encode(Sha1::digest(b"old")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
