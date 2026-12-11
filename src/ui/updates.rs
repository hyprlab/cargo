//! Updates of Cargo itself, from the window's side: when to look, the
//! rail's indicator and the main menu's entry that say what was found, the
//! dialog they open, and the update and restart that follow. What is
//! looked at, and how an install is updated, is `crate::updates`.
//!
//! Nothing opens by itself: a newer version shows as an indicator above
//! Settings at the foot of the rail, and the dialog opens from there.

mod dialog;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::{i18n, i18n_f};
use crate::ui::window::Win;
use crate::updates::{flatpak, Found, Install, Version};

/// The first look comes a minute after the start, out of its way.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// Then once a day, for an app left open for days.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where an update stands.
#[derive(Debug, Clone, Default, PartialEq)]
enum State {
    #[default]
    Idle,
    /// A check the person asked for is on its way.
    Checking,
    /// A newer version can be installed.
    Available(Found),
    /// It is being installed, this far (0 to 100).
    Installing(Found, u32),
    /// It is installed; a restart runs it.
    Ready(Option<Version>),
}

/// The update state the window keeps.
#[derive(Default)]
pub struct Updates {
    install: Option<Install>,
    state: RefCell<State>,
    monitor: RefCell<Option<flatpak::Monitor>>,
    cancel: Arc<AtomicBool>,
    dialog: RefCell<Option<adw::AlertDialog>>,
    progress: RefCell<Option<gtk::ProgressBar>>,
}

impl Updates {
    pub fn new() -> Updates {
        Updates { install: Install::detect(), ..Default::default() }
    }

    fn state(&self) -> State {
        self.state.borrow().clone()
    }

    fn set_state(&self, state: State) {
        *self.state.borrow_mut() = state;
    }

    /// The main menu's entry for updates, when this install has them: its
    /// label for where the update stands.
    pub fn menu_label(&self) -> Option<String> {
        let install = self.install.as_ref()?;
        match self.state() {
            State::Available(_) => Some(i18n("Update Available…")),
            State::Installing(..) => Some(i18n("Installing Update…")),
            State::Ready(_) => Some(i18n("Restart to Update…")),
            // The portal says when there is something; it cannot be asked.
            State::Idle | State::Checking if install == &Install::Flatpak => None,
            State::Idle | State::Checking => Some(i18n("Check for Updates…")),
        }
    }

    /// The rail's indicator for where the update stands: its label, or None
    /// while there is nothing to say. Settings turns it off for news, as
    /// Skip This Version does for that version; an update the person
    /// started keeps it.
    pub fn indicator(&self) -> Option<String> {
        let settings = crate::config::get();
        match self.state() {
            State::Available(_) if !settings.check_updates => None,
            State::Available(Found { version: Some(v), .. }) if settings.skipped_update == v.display() => None,
            State::Available(_) => Some(i18n("Update Available")),
            State::Installing(..) => Some(i18n("Installing Update")),
            State::Ready(_) => Some(i18n("Restart to Update")),
            State::Idle | State::Checking => None,
        }
    }
}

impl Win {
    /// Called once the window is built: start looking, if this install is
    /// one the app can look for.
    pub fn start_update_checks(self: &Rc<Self>) {
        if self.updates.install.is_none() {
            return;
        }
        // The Flatpak's monitor reports by itself once the first look has
        // started it; the daily look only starts it again if Settings
        // turned the checks back on.
        // A debug build can look sooner, to try the indicator by hand.
        let first = std::env::var("CARGO_FTP_UPDATES_FIRST")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .and_then(|s| s.parse().ok())
            .map_or(FIRST_CHECK, Duration::from_secs);
        let me = Rc::downgrade(self);
        glib::timeout_add_local_once(first, move || {
            if let Some(w) = me.upgrade() {
                w.check_for_updates(false);
            }
            glib::timeout_add_local(EVERY, move || match me.upgrade() {
                Some(w) => {
                    w.check_for_updates(false);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        });
        self.refresh_updates();
    }

    /// The rail's indicator and the main menu's entry: what either says
    /// follows the state, and they open the dialog (`win.updates`).
    pub fn show_update(self: &Rc<Self>) {
        match self.updates.state() {
            State::Idle => self.check_for_updates(true),
            State::Checking => {}
            _ => self.show_update_dialog(),
        }
    }

    /// Bring the indicator and the menu in line with the state.
    pub fn refresh_updates(&self) {
        self.rebuild_help_menu();
        self.rebuild_rail();
    }

    /// Look for a newer version; `asked` when the person chose Check for
    /// Updates, which also reports finding nothing.
    fn check_for_updates(self: &Rc<Self>, asked: bool) {
        let Some(install) = self.updates.install.clone() else { return };
        if install == Install::Flatpak {
            self.start_flatpak_monitor();
            return;
        }
        let busy = !matches!(self.updates.state(), State::Idle | State::Available(_));
        if busy || (!asked && !crate::config::get().check_updates) {
            return;
        }
        if asked {
            self.updates.set_state(State::Checking);
            self.status.set(&i18n("Checking for updates…"), crate::ui::statusbar::Tone::Busy);
        }
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = crate::runtime::run(crate::updates::check(install)).await;
            if let Some(w) = me.upgrade() {
                w.on_checked(asked, result);
            }
        });
    }

    fn on_checked(self: &Rc<Self>, asked: bool, result: Result<Option<Found>, String>) {
        if self.updates.state() == State::Checking {
            self.updates.set_state(State::Idle);
        }
        match result {
            // A check that ends after an update has started says nothing new.
            Ok(Some(found)) if matches!(self.updates.state(), State::Idle | State::Available(_)) => {
                let version = found.version.as_ref().map(Version::display);
                tracing::info!("updates: {} available", version.as_deref().unwrap_or("a newer version"));
                self.updates.set_state(State::Available(found));
                if asked {
                    self.update_status();
                    self.show_update_dialog();
                }
            }
            Ok(None) if asked => self.set_status_note(&i18n_f(
                "Version {version} is the newest",
                &[("version", &crate::updates::running().display())],
            )),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("updates: check failed: {e}");
                if asked {
                    self.report_error(&i18n_f("Could not check for updates: {reason}", &[("reason", &e)]));
                }
            }
        }
        self.refresh_updates();
    }

    fn start_flatpak_monitor(self: &Rc<Self>) {
        if self.updates.monitor.borrow().is_some() || !crate::config::get().check_updates {
            return;
        }
        let me = Rc::downgrade(self);
        match flatpak::Monitor::start(move |event| {
            if let Some(w) = me.upgrade() {
                w.on_flatpak_event(event);
            }
        }) {
            Ok(monitor) => *self.updates.monitor.borrow_mut() = Some(monitor),
            Err(e) => tracing::warn!("updates: no Flatpak update monitor: {e}"),
        }
    }

    fn on_flatpak_event(self: &Rc<Self>, event: flatpak::Event) {
        match event {
            flatpak::Event::Available => {
                if matches!(self.updates.state(), State::Idle | State::Checking) {
                    self.updates.set_state(State::Available(Found { version: None, bundle: None }));
                }
            }
            flatpak::Event::Installed => {
                // After Update, the restart is the next step; after
                // Software updated it in the background, only news.
                let asked = matches!(self.updates.state(), State::Installing(..));
                if self.updates.state() != State::Ready(None) {
                    self.updates.set_state(State::Ready(None));
                    if asked {
                        self.show_update_dialog();
                    }
                }
            }
            flatpak::Event::Progress(share) => self.on_update_progress(share),
            flatpak::Event::Failed(e) => {
                if matches!(self.updates.state(), State::Installing(..)) {
                    self.on_update_failed(e);
                }
            }
        }
        self.refresh_updates();
    }

    /// Update, in the dialog: the AppImage downloads its successor, the
    /// Flatpak asks the portal.
    fn install_update(self: &Rc<Self>) {
        let (Some(install), State::Available(found)) = (self.updates.install.clone(), self.updates.state()) else {
            return;
        };
        match install {
            Install::Flatpak => {
                let monitor = self.updates.monitor.borrow();
                let Some(monitor) = monitor.as_ref() else { return };
                let me = Rc::downgrade(self);
                monitor.update(move |e| {
                    if let Some(w) = me.upgrade() {
                        w.on_update_failed(e);
                    }
                });
            }
            Install::AppImage(path) => {
                let Some(bundle) = found.bundle.clone() else { return };
                self.updates.cancel.store(false, Ordering::Relaxed);
                let cancel = Arc::clone(&self.updates.cancel);
                let (tx, rx) = async_channel::unbounded();
                let me = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    while let Ok(share) = rx.recv().await {
                        match me.upgrade() {
                            Some(w) => w.on_update_progress(share),
                            None => break,
                        }
                    }
                });
                let me = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    let result = crate::runtime::run(crate::updates::install_appimage(path, bundle, cancel, move |share| {
                        let _ = tx.try_send(share);
                    }))
                    .await;
                    if let Some(w) = me.upgrade() {
                        match result {
                            Ok(()) => w.on_update_installed(),
                            Err(e) => w.on_update_failed(e),
                        }
                    }
                });
            }
            Install::Rpm | Install::Deb => return,
        }
        self.updates.set_state(State::Installing(found, 0));
        self.show_update_dialog();
        self.refresh_updates();
    }

    fn on_update_progress(&self, share: u32) {
        if let State::Installing(_, done) = &mut *self.updates.state.borrow_mut() {
            *done = share;
        }
        if let Some(bar) = self.updates.progress.borrow().as_ref() {
            bar.set_fraction(f64::from(share) / 100.0);
        }
    }

    fn on_update_installed(self: &Rc<Self>) {
        let version = match self.updates.state() {
            State::Installing(found, _) => found.version,
            _ => None,
        };
        self.updates.set_state(State::Ready(version));
        // The person started it and waits on it: the restart is the next
        // step, not news.
        self.show_update_dialog();
        self.refresh_updates();
    }

    fn on_update_failed(self: &Rc<Self>, e: String) {
        tracing::warn!("updates: install failed: {e}");
        let found = match self.updates.state() {
            State::Installing(found, _) => Some(found),
            _ => None,
        };
        // Read before the dialog goes, and cleared for the next try.
        let cancelled = self.updates.cancel.swap(false, Ordering::Relaxed);
        self.close_update_dialog();
        if cancelled {
            // Cancelled: the update is still there to install.
            if let Some(found) = found {
                self.updates.set_state(State::Available(found));
            }
        } else {
            self.updates.set_state(State::Idle);
            let mut text = i18n_f("Could not update: {reason}", &[("reason", &e)]);
            if self.updates.install == Some(Install::Flatpak) {
                text.push(' ');
                text.push_str(&i18n("Software can install it instead."));
            }
            self.report_error(&text);
        }
        self.refresh_updates();
    }

    /// Restart Now: the restart helper starts the newest installed build
    /// once this one is gone (see `crate::restart`).
    fn restart_into_update(self: &Rc<Self>) {
        if self.drawer.transfers.active() > 0 {
            return;
        }
        let me = Rc::downgrade(self);
        crate::restart::launch(move |result| {
            let Some(w) = me.upgrade() else { return };
            match result {
                Ok(()) => {
                    if let Some(quit) = w.app.lookup_action("quit") {
                        quit.activate(None);
                    }
                }
                Err(e) => {
                    tracing::warn!("updates: restart helper failed: {e}");
                    w.report_error(&i18n("Could not restart. Quit and open the app again to use the new version."));
                }
            }
        });
    }
}
