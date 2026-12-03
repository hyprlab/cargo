//! Where the app keeps its files.

use std::path::PathBuf;

const DIR: &str = "cargo-ftp";

/// Settings and sites: ~/.config/cargo-ftp.
pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join(DIR)
}

/// Known host keys and trusted certificates: ~/.local/share/cargo-ftp.
pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(DIR)
}

/// Files opened for editing: ~/.cache/cargo-ftp.
pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| std::env::temp_dir()).join(DIR)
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
