//! Cargo: a file transfer client for GNOME.

pub mod app;
pub mod config;
pub mod console;
pub mod i18n;
pub mod paths;
pub mod remote;
pub mod restart;
pub mod runtime;
pub mod secrets;
pub mod session;
pub mod sites;
pub mod transfer;
pub mod ui;
pub mod updates;

pub const APP_ID: &str = if cfg!(feature = "beta") {
    "co.hyprlab.Cargo.Beta"
} else {
    STABLE_APP_ID
};

/// The stable app's ID: where a beta Flatpak finds the files it shares.
pub const STABLE_APP_ID: &str = "co.hyprlab.Cargo";

/// The name shown in the window, the About window and the launcher.
pub const APP_NAME: &str = if cfg!(feature = "beta") { "Cargo (beta)" } else { "Cargo" };
