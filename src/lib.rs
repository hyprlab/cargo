//! Cargo: a file transfer client for GNOME.

pub mod app;
pub mod config;
pub mod console;
pub mod i18n;
pub mod paths;
pub mod remote;
pub mod runtime;
pub mod secrets;
pub mod session;
pub mod sites;
pub mod transfer;
pub mod ui;

pub const APP_ID: &str = "co.hyprlab.Cargo";
