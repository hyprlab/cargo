//! Where the app keeps its files.

use std::path::PathBuf;

const DIR: &str = "cargo-ftp";

/// In the beta's Flatpak, the stable app's sandbox folder: without it the
/// beta (its own app ID, so its own sandbox) would start with no sites.
/// The beta's manifest grants `~/.var/app/co.hyprlab.Cargo`. Outside
/// Flatpak both channels already share ~/.config/cargo-ftp.
fn shared_base(kind: &str) -> Option<PathBuf> {
    if !cfg!(feature = "beta") || std::env::var("FLATPAK_ID").ok().as_deref() != Some(crate::APP_ID) {
        return None;
    }
    Some(dirs::home_dir()?.join(".var/app").join(crate::STABLE_APP_ID).join(kind))
}

/// Settings and sites: ~/.config/cargo-ftp.
pub fn config_dir() -> PathBuf {
    shared_base("config")
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(DIR)
}

/// Known host keys and trusted certificates: ~/.local/share/cargo-ftp.
pub fn data_dir() -> PathBuf {
    shared_base("data")
        .or_else(dirs::data_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(DIR)
}

/// Files opened for editing: ~/.cache/cargo-ftp.
pub fn cache_dir() -> PathBuf {
    shared_base("cache")
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join(DIR)
}

/// The user's home folder, where the left pane starts.
pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Write `contents` to `path` through a temporary file beside it, so a
/// crash mid-write never leaves half a file.
pub fn write_atomic(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}
