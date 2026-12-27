//! The app's settings, kept in ~/.config/cargo-ftp/settings.toml.
//!
//! A file that fails to parse is never overwritten with defaults: it is
//! copied aside first, so a newer version's settings survive an older
//! binary, and a hand edit gone wrong can be put right.

use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

/// What happens when a transfer finds a file already where it is going.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictPolicy {
    #[default]
    Ask,
    Overwrite,
    /// Overwrite only when the source is newer.
    OverwriteIfNewer,
    /// Overwrite when the size or the date differ.
    OverwriteIfDifferent,
    /// Carry on from where the smaller file ends.
    Resume,
    /// Keep both: the new copy gets a numbered name.
    Rename,
    Skip,
}

impl ConflictPolicy {
    pub const CHOICES: [ConflictPolicy; 7] = [
        ConflictPolicy::Ask,
        ConflictPolicy::Overwrite,
        ConflictPolicy::OverwriteIfNewer,
        ConflictPolicy::OverwriteIfDifferent,
        ConflictPolicy::Resume,
        ConflictPolicy::Rename,
        ConflictPolicy::Skip,
    ];
}

/// What double-clicking a file on the server does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DoubleClick {
    #[default]
    Download,
    Edit,
    Nothing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DateStyle {
    /// "Today 14:02", "Yesterday", then the date.
    #[default]
    Relative,
    /// Always the full date and time.
    Full,
}

/// What a pane's list is sorted by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sort {
    /// The column's id: "name", "size", "kind", "modified", "permissions".
    pub column: String,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort {
            column: "name".into(),
            descending: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // General
    pub reconnect_last_site: bool,
    pub confirm_delete: bool,
    pub remote_double_click: DoubleClick,

    // Appearance
    pub color_scheme: ColorScheme,
    pub show_status_bar: bool,
    pub rail_status_dots: bool,

    // File browser
    pub show_hidden: bool,
    pub folders_first: bool,
    pub show_permissions: bool,
    pub show_kind: bool,
    pub date_style: DateStyle,

    // Transfers
    pub concurrent_transfers: u32,
    pub conflict_policy: ConflictPolicy,
    pub preserve_mtime: bool,
    pub skip_patterns: String,
    pub notify_when_done: bool,
    pub clear_finished: bool,

    // Editing
    /// Empty: the default application for the file's type.
    pub editor_command: String,
    pub upload_on_save: bool,

    // Connections
    pub timeout_secs: u64,
    /// Zero turns keep-alive off.
    pub keepalive_secs: u64,
    pub reconnect: bool,

    // Console
    pub console_timestamps: bool,
    pub console_max_lines: u32,
    pub console_wrap: bool,

    // Updates
    /// Look for a newer version once a day.
    pub check_updates: bool,
    /// The version Skip This Version was chosen for: the rail no longer
    /// shows it, though Check for Updates still offers it.
    pub skipped_update: String,

    // Window state
    pub window_width: i32,
    pub window_height: i32,
    pub window_maximized: bool,
    pub last_local_path: String,
    pub last_site: String,
    pub drawer_open: bool,
    pub drawer_page: String,
    pub drawer_height: i32,
    pub left_sort: Sort,
    pub right_sort: Sort,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            reconnect_last_site: false,
            confirm_delete: true,
            remote_double_click: DoubleClick::Download,
            color_scheme: ColorScheme::System,
            show_status_bar: true,
            rail_status_dots: true,
            show_hidden: false,
            folders_first: false,
            show_permissions: false,
            show_kind: true,
            date_style: DateStyle::Relative,
            concurrent_transfers: 3,
            conflict_policy: ConflictPolicy::Ask,
            preserve_mtime: true,
            skip_patterns: ".DS_Store, Thumbs.db, desktop.ini".into(),
            notify_when_done: true,
            clear_finished: false,
            editor_command: String::new(),
            upload_on_save: true,
            timeout_secs: 30,
            keepalive_secs: 60,
            reconnect: true,
            console_timestamps: true,
            console_max_lines: 5000,
            console_wrap: false,
            check_updates: true,
            skipped_update: String::new(),
            window_width: 1180,
            window_height: 760,
            window_maximized: false,
            last_local_path: String::new(),
            last_site: String::new(),
            drawer_open: false,
            drawer_page: "transfers".into(),
            drawer_height: 220,
            left_sort: Sort::default(),
            right_sort: Sort::default(),
        }
    }
}

impl Settings {
    /// The skip patterns as globs.
    pub fn skip_globs(&self) -> Vec<glob::Pattern> {
        self.skip_patterns
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|s| glob::Pattern::new(s).ok())
            .collect()
    }
}

fn file() -> std::path::PathBuf {
    crate::paths::config_dir().join("settings.toml")
}

fn store() -> &'static RwLock<Settings> {
    static S: OnceLock<RwLock<Settings>> = OnceLock::new();
    S.get_or_init(|| RwLock::new(load()))
}

fn load() -> Settings {
    let path = file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Settings::default();
    };
    match toml::from_str(&text) {
        Ok(s) => s,
        Err(e) => {
            let aside = path.with_extension("toml.unreadable");
            tracing::warn!("settings.toml does not parse ({e}); kept as {}", aside.display());
            let _ = std::fs::copy(&path, aside);
            Settings::default()
        }
    }
}

/// Read one thing from the settings without copying them all: for code that
/// runs per item, such as a list's sorting and filtering.
pub fn with<T>(f: impl FnOnce(&Settings) -> T) -> T {
    match store().read() {
        Ok(s) => f(&s),
        Err(e) => f(&e.into_inner()),
    }
}

/// A copy of the current settings.
pub fn get() -> Settings {
    store().read().map(|s| s.clone()).unwrap_or_default()
}

/// Change the settings and save them.
pub fn update(f: impl FnOnce(&mut Settings)) {
    let snapshot = {
        let Ok(mut s) = store().write() else { return };
        f(&mut s);
        s.clone()
    };
    match toml::to_string_pretty(&snapshot) {
        Ok(text) => {
            if let Err(e) = crate::paths::write_atomic(&file(), text.as_bytes()) {
                tracing::warn!("could not save settings: {e}");
            }
        }
        Err(e) => tracing::warn!("could not serialize settings: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let s: Settings = toml::from_str("show_hidden = true").unwrap();
        assert!(s.show_hidden);
        assert_eq!(s.concurrent_transfers, 3);
    }

    #[test]
    fn sort_survives_a_save() {
        let s = Settings {
            left_sort: Sort {
                column: "modified".into(),
                descending: true,
            },
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.left_sort, s.left_sort);
        assert_eq!(back.right_sort, Sort::default());
    }

    #[test]
    fn skip_patterns_split() {
        let s = Settings::default();
        let g = s.skip_globs();
        assert!(g.iter().any(|p| p.matches(".DS_Store")));
        assert!(!g.iter().any(|p| p.matches("index.html")));
    }
}
