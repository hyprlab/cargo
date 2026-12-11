//! The update dialog, after Sparkle's on macOS: what was found, with
//! Update, Later or Skip This Version; then the download's progress; then
//! Restart Now. The packages' dialog gives the command instead, since
//! installing them needs the administrator. It opens when asked for (the
//! rail's indicator, the main menu), never by itself.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use adw::prelude::*;

use super::State;
use crate::i18n::{i18n, i18n_f};
use crate::ui::window::Win;
use crate::updates::{Found, Install};

/// The release page for a version, where its notes are.
fn release_notes_url(version: &str) -> String {
    format!("https://github.com/hyprlab/cargo/releases/tag/v{version}")
}

impl Win {
    /// Show the dialog for where the update stands.
    pub(super) fn show_update_dialog(self: &Rc<Self>) {
        self.close_update_dialog();
        let dialog = match self.updates.state() {
            State::Available(found) => self.available_dialog(&found),
            State::Installing(_, done) => self.installing_dialog(done),
            State::Ready(version) => self.ready_dialog(version.map(|v| v.display())),
            State::Idle | State::Checking => return,
        };
        // Forget it once it closes, however it closes.
        let me = Rc::downgrade(self);
        dialog.connect_closed(move |d| {
            let Some(w) = me.upgrade() else { return };
            if w.updates.dialog.borrow().as_ref() == Some(d) {
                w.updates.dialog.borrow_mut().take();
                w.updates.progress.borrow_mut().take();
            }
        });
        dialog.present(Some(&self.window));
        *self.updates.dialog.borrow_mut() = Some(dialog);
    }

    pub(super) fn close_update_dialog(&self) {
        self.updates.progress.borrow_mut().take();
        let dialog = self.updates.dialog.borrow_mut().take();
        if let Some(dialog) = dialog {
            dialog.force_close();
        }
    }

    fn available_dialog(self: &Rc<Self>, found: &Found) -> adw::AlertDialog {
        let version = found.version.as_ref().map(|v| v.display());
        let mut body = match &version {
            Some(v) => i18n_f(
                "Version {new} is available. You have {old}.",
                &[("new", v), ("old", &crate::updates::running().display())],
            ),
            None => i18n("A newer version is available."),
        };
        let command = self.updates.install.as_ref().and_then(Install::command);
        if command.is_some() {
            body.push_str("\n\n");
            body.push_str(&i18n("Install it with Software, or in a terminal:"));
        }
        let dialog = adw::AlertDialog::new(Some(&i18n("Update Available")), Some(&body));
        let extra = gtk::Box::new(gtk::Orientation::Vertical, 12);
        if let Some(command) = &command {
            let label = gtk::Label::new(Some(command));
            label.set_selectable(true);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.add_css_class("monospace");
            // The dialog gives it the focus, which selects it all; the
            // command reads better unmarked, and Copy Command copies it.
            label.connect_map(|l| {
                let l = l.clone();
                gtk::glib::idle_add_local_once(move || l.select_region(0, 0));
            });
            extra.append(&label);
        }
        if let Some(v) = &version {
            let url = release_notes_url(v);
            let link = gtk::Button::with_label(&i18n("Release Notes"));
            link.add_css_class("link");
            link.set_halign(gtk::Align::Center);
            let window = self.window.clone();
            link.connect_clicked(move |_| {
                gtk::UriLauncher::new(&url).launch(Some(&window), gtk::gio::Cancellable::NONE, |r| {
                    if let Err(e) = r {
                        tracing::warn!("open link: {e}");
                    }
                });
            });
            extra.append(&link);
        }
        if extra.first_child().is_some() {
            dialog.set_extra_child(Some(&extra));
        }
        if version.is_some() {
            dialog.add_response("skip", &i18n("Skip This Version"));
        }
        dialog.add_response("later", &i18n("Later"));
        let main = if command.is_some() { "copy" } else { "update" };
        if command.is_some() {
            dialog.add_response("copy", &i18n("Copy Command"));
        } else {
            dialog.add_response("update", &i18n("Update"));
        }
        dialog.set_response_appearance(main, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(main));
        dialog.set_close_response("later");
        let me = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let Some(w) = me.upgrade() else { return };
            match response {
                "skip" => {
                    if let Some(v) = &version {
                        crate::config::update(|s| s.skipped_update = v.clone());
                        w.refresh_updates();
                    }
                }
                "update" => {
                    // After the dialog has gone: Update opens the next one.
                    let w = w.clone();
                    gtk::glib::idle_add_local_once(move || w.install_update());
                }
                "copy" => {
                    if let Some(command) = &command {
                        w.window.clipboard().set_text(command);
                    }
                }
                _ => {}
            }
        });
        dialog
    }

    fn installing_dialog(&self, done: u32) -> adw::AlertDialog {
        let dialog = adw::AlertDialog::new(Some(&i18n("Installing Update")), None);
        let bar = gtk::ProgressBar::new();
        bar.set_fraction(f64::from(done) / 100.0);
        bar.set_margin_top(6);
        dialog.set_extra_child(Some(&bar));
        *self.updates.progress.borrow_mut() = Some(bar);
        // The AppImage's download can stop; the portal's update cannot.
        // Either goes out of the way, and the rail's indicator brings it
        // back.
        if matches!(self.updates.install, Some(Install::AppImage(_))) {
            dialog.add_response("cancel", &i18n("Cancel"));
            let cancel = Arc::clone(&self.updates.cancel);
            dialog.connect_response(Some("cancel"), move |_, _| cancel.store(true, Ordering::Relaxed));
        }
        dialog.add_response("hide", &i18n("Hide"));
        dialog.set_close_response("hide");
        dialog
    }

    fn ready_dialog(self: &Rc<Self>, version: Option<String>) -> adw::AlertDialog {
        let mut body = match &version {
            Some(v) => i18n_f("Version {new} is installed. Restart to use it.", &[("new", v)]),
            None => i18n("A newer version is installed. Restart to use it."),
        };
        let busy = self.drawer.transfers.active() > 0;
        if busy {
            body.push_str("\n\n");
            body.push_str(&i18n("Transfers are running. Restart once they finish."));
        }
        let dialog = adw::AlertDialog::new(Some(&i18n("Restart to Update")), Some(&body));
        dialog.add_responses(&[("later", &i18n("Later")), ("restart", &i18n("Restart Now"))]);
        dialog.set_response_appearance("restart", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("restart", !busy);
        dialog.set_default_response(Some(if busy { "later" } else { "restart" }));
        dialog.set_close_response("later");
        let me = Rc::downgrade(self);
        dialog.connect_response(Some("restart"), move |_, _| {
            if let Some(w) = me.upgrade() {
                w.restart_into_update();
            }
        });
        dialog
    }
}
