//! Which site each pane shows, and its connection: picking a site,
//! connecting, trying again, disconnecting, and the window title that
//! names it. The right pane shows the site picked in the rail; the left one
//! shows this computer, or a server opened on the left to copy between two
//! servers.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::{start_path, Conn, Win};
use crate::i18n::{i18n, i18n_f};
use crate::session::{Session, SessionState};
use crate::sites::Site;
use crate::ui::pane::{Side, Source};

impl Win {
    /// The site in the right pane.
    pub fn current_site(&self) -> Option<Site> {
        let id = self.current.borrow().clone()?;
        self.site(&id)
    }

    pub fn site(&self, id: &str) -> Option<Site> {
        self.sites.borrow().iter().find(|s| s.id == id).cloned()
    }

    /// The site a pane is set to show, connected or not; None on the left
    /// is this computer.
    pub fn site_on(&self, side: Side) -> Option<String> {
        match side {
            Side::Local => self.left_site.borrow().clone(),
            Side::Remote => self.current.borrow().clone(),
        }
    }

    fn set_site_on(&self, side: Side, id: Option<String>) {
        match side {
            Side::Local => *self.left_site.borrow_mut() = id,
            Side::Remote => *self.current.borrow_mut() = id,
        }
    }

    /// The panes set to show the site `id`.
    pub fn sides_showing(&self, id: &str) -> Vec<Side> {
        [Side::Local, Side::Remote]
            .into_iter()
            .filter(|s| self.site_on(*s).as_deref() == Some(id))
            .collect()
    }

    /// The site the title and the Disconnect button are about: the pane in
    /// focus's server, else the other pane's.
    pub fn focus_site(&self) -> Option<Site> {
        let active = self.active.get();
        let id = self.site_on(active).or_else(|| self.site_on(active.other()))?;
        self.site(&id)
    }

    /// Show a site in the right pane, connecting first if need be.
    pub fn pick_site(self: &Rc<Self>, id: &str) {
        self.open_site(id, Side::Remote);
    }

    /// Keep the folder a pane shows, to come back to it.
    fn remember_folder(&self, side: Side) {
        let pane = self.pane(side);
        let cwd = pane.cwd();
        if cwd.is_empty() {
            return;
        }
        match self.site_on(side) {
            Some(id) => {
                if let Some(c) = self.conns.borrow_mut().get_mut(&id) {
                    c.cwd = Some(cwd);
                }
            }
            None if pane.is_local() => *self.local_cwd.borrow_mut() = cwd,
            None => {}
        }
    }

    /// Show a site in either pane, connecting first if need be.
    pub fn open_site(self: &Rc<Self>, id: &str, side: Side) {
        let Some(site) = self.site(id) else { return };
        if self.site_on(side).as_deref() != Some(id) {
            self.remember_folder(side);
        }
        self.set_site_on(side, Some(id.to_string()));
        if self.narrow.get() {
            self.narrow_toggle
                .set_active_name(Some(if side == Side::Local { "local" } else { "remote" }));
        }
        let pane = self.pane(side);
        let existing = self
            .conns
            .borrow()
            .get(id)
            .map(|c| (c.state, c.session.clone(), c.cwd.clone()));
        match existing {
            Some((_, Some(session), cwd)) => {
                let path = cwd.unwrap_or_else(|| start_path(&site, &session));
                pane.set_source(Source::Remote { site_id: site.id.clone(), session }, &path);
            }
            Some((SessionState::Connecting, None, _)) => pane.show_connecting(&site.display_name()),
            _ => self.connect(site),
        }
        self.after_pick();
    }

    /// Put this computer back in the left pane.
    pub fn show_local(self: &Rc<Self>) {
        if self.left_site.borrow().is_none() && self.local.is_local() {
            return;
        }
        self.remember_folder(Side::Local);
        let was = self.left_site.borrow_mut().take();
        if was.is_some() {
            *self.left_last.borrow_mut() = was;
        }
        let remembered = self.local_cwd.borrow().clone();
        let path = [remembered, crate::config::get().last_local_path]
            .into_iter()
            .find(|p| !p.is_empty() && std::path::Path::new(p).is_dir())
            .unwrap_or_else(|| crate::paths::home().to_string_lossy().into_owned());
        self.local.set_source(Source::Local, &path);
        self.after_pick();
    }

    pub(super) fn after_pick(&self) {
        self.update_title();
        self.rebuild_rail();
        self.update_transfer_button();
        self.update_status();
        // The narrow layout's switch names what each pane shows.
        let name = |side: Side, fallback: String| {
            self.site_on(side).and_then(|id| self.site(&id)).map_or(fallback, |s| s.display_name())
        };
        if let Some(t) = self.narrow_toggle.toggle_by_name("local") {
            t.set_label(Some(&name(Side::Local, i18n("This Computer"))));
        }
        if let Some(t) = self.narrow_toggle.toggle_by_name("remote") {
            t.set_label(Some(&name(Side::Remote, i18n("Server"))));
        }
        if let Some(id) = self.current.borrow().clone() {
            if self.site(&id).is_some_and(|s| !s.transient) {
                crate::config::update(|s| s.last_site = id.clone());
            }
        }
    }

    pub(super) fn connect(self: &Rc<Self>, site: Site) {
        static ATTEMPTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let attempt = ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = site.id.clone();
        self.conns.borrow_mut().insert(
            id.clone(),
            Conn { attempt, state: SessionState::Connecting, session: None, cwd: None, error: None },
        );
        for side in self.sides_showing(&id) {
            self.pane(side).show_connecting(&site.display_name());
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            let s = site.clone();
            let result = crate::runtime::run(Session::open(s, crate::runtime::UiPrompter::shared())).await;
            // Disconnected while connecting, maybe connected again since:
            // what came back belongs to no attempt still wanted.
            if me.conns.borrow().get(&id).map(|c| c.attempt) != Some(attempt) {
                return;
            }
            let showing = me.sides_showing(&id);
            match result {
                Ok(session) => {
                    if let Some(c) = me.conns.borrow_mut().get_mut(&id) {
                        c.state = SessionState::Connected;
                        c.session = Some(session.clone());
                        c.error = None;
                    }
                    let path = start_path(&site, &session);
                    for side in &showing {
                        me.pane(*side)
                            .set_source(Source::Remote { site_id: id.clone(), session: session.clone() }, &path);
                    }
                    // The site's own folder on this computer, when this
                    // computer is on screen beside it.
                    if showing.contains(&Side::Remote) && me.local.is_local() && !site.local_path.is_empty() {
                        let lp = crate::sites::expand_home(&site.local_path);
                        if std::path::Path::new(&lp).is_dir() {
                            me.local.go(&lp);
                        }
                    }
                }
                Err(e) if e.kind == crate::remote::ErrorKind::Cancelled => {
                    me.conns.borrow_mut().remove(&id);
                    me.leave(&id);
                    me.drop_transient(&id);
                }
                Err(e) => {
                    if let Some(c) = me.conns.borrow_mut().get_mut(&id) {
                        c.state = SessionState::Failed;
                        c.error = Some(e.message.clone());
                    }
                    for side in &showing {
                        me.pane(*side).show_failed(&e.message);
                    }
                    if !showing.is_empty() {
                        me.report_error(&i18n_f(
                            "Could not connect to {site}: {reason}",
                            &[("site", &site.display_name()), ("reason", &e.message)],
                        ));
                    }
                }
            }
            me.update_title();
            me.rebuild_rail();
            me.update_transfer_button();
            me.update_status();
        });
        self.update_title();
    }

    /// Take the site `id` off the panes showing it: the right pane is left
    /// empty, the left one goes back to this computer.
    fn leave(self: &Rc<Self>, id: &str) {
        for side in self.sides_showing(id) {
            match side {
                Side::Remote => {
                    self.remote.show_disconnected();
                    *self.current.borrow_mut() = None;
                }
                Side::Local => self.show_local(),
            }
        }
    }

    /// Try a pane's site again after a failure.
    pub fn reconnect(self: &Rc<Self>, side: Side) {
        let Some(site) = self.site_on(side).and_then(|id| self.site(&id)) else { return };
        self.conns.borrow_mut().remove(&site.id);
        *self.error.borrow_mut() = None;
        self.connect(site);
        self.rebuild_rail();
    }

    pub fn disconnect(self: &Rc<Self>, id: &str) {
        self.conns.borrow_mut().remove(id);
        crate::transfer::pool::forget(id);
        self.leave(id);
        // Nothing to switch back to on the left any more (leaving the left
        // pane above remembered it).
        if self.left_last.borrow().as_deref() == Some(id) {
            *self.left_last.borrow_mut() = None;
        }
        self.drop_transient(id);
        self.update_title();
        self.rebuild_rail();
        self.update_transfer_button();
        self.update_status();
    }

    pub(super) fn update_title(&self) {
        // Synchronize compares this computer's folder with a server's.
        let left_local = self.left_site.borrow().is_none();
        let right_live = self.current.borrow().as_ref().is_some_and(|id| {
            matches!(
                self.conns.borrow().get(id).map(|c| c.state),
                Some(SessionState::Connected | SessionState::Reconnecting)
            )
        });
        self.sync_btn.set_visible(left_local && right_live);
        match self.focus_site() {
            Some(site) => {
                self.title.set_title(&site.display_name());
                let state = self.conns.borrow().get(&site.id).map(|c| c.state);
                let sub = match state {
                    Some(SessionState::Connecting) => i18n("Connecting…"),
                    Some(SessionState::Reconnecting) => i18n("Reconnecting…"),
                    Some(SessionState::Failed) => i18n("Not connected"),
                    _ => format!("{} · {}", site.address(), site.protocol.label()),
                };
                self.title.set_subtitle(&sub);
            }
            None => {
                self.title.set_title(crate::APP_NAME);
                self.title.set_subtitle(&i18n("Not connected"));
            }
        }
        self.update_pane_buttons();
    }

    /// Show this computer on the left when it shows a server, else the
    /// server it showed last, while that one is still connected.
    pub fn switch_left(self: &Rc<Self>) {
        if self.left_site.borrow().is_some() {
            self.show_local();
        } else if let Some(id) = self.left_return() {
            self.open_site(&id, Side::Local);
        }
    }

    /// The server the left pane can switch back to: the last one it
    /// showed, while it is connected and still a site.
    fn left_return(&self) -> Option<String> {
        let id = self.left_last.borrow().clone()?;
        (self.conns.borrow().contains_key(&id) && self.site(&id).is_some()).then_some(id)
    }

    /// Each pane's Disconnect, and the left pane's switch.
    fn update_pane_buttons(&self) {
        for side in [Side::Local, Side::Remote] {
            // Shown while connecting or failed too, to give up on it.
            let has_site = self.site_on(side).is_some_and(|id| self.conns.borrow().contains_key(&id));
            let switch = match side {
                Side::Remote => None,
                Side::Local if self.left_site.borrow().is_some() => {
                    Some(("computer-symbolic".to_string(), i18n("Show This Computer")))
                }
                Side::Local => self.left_return().and_then(|id| self.site(&id)).map(|s| {
                    ("cargo-server-symbolic".to_string(), i18n_f("Show {site}", &[("site", &s.display_name())]))
                }),
            };
            self.pane(side)
                .set_server_buttons(switch.as_ref().map(|(i, t)| (i.as_str(), t.as_str())), has_site);
        }
    }

    /// What copying a pane's selection to the other pane does, or None
    /// when the other pane has nowhere to put it.
    fn copy_kind(&self, side: Side) -> Option<CopyKind> {
        let (from, to) = (self.pane(side), self.pane(side.other()));
        match (from.is_local(), from.site_id(), to.is_local(), to.site_id()) {
            (true, _, _, Some(_)) => Some(CopyKind::Upload),
            (_, Some(_), true, _) => Some(CopyKind::Download),
            (_, Some(_), _, Some(id)) => {
                Some(CopyKind::Relay(self.site(&id).map(|s| s.display_name()).unwrap_or_default()))
            }
            _ => None,
        }
    }

    /// The menu item for copying a pane's selection to the other pane.
    pub fn copy_label(&self, side: Side) -> Option<String> {
        self.copy_kind(side).map(|k| match k {
            CopyKind::Upload => i18n("Upload"),
            CopyKind::Download => i18n("Download"),
            CopyKind::Relay(site) => i18n_f("Copy to {site}", &[("site", &site)]),
        })
    }

    /// The header's copy button: its arrow points from the pane in focus
    /// to the other, and its tooltip says what it does.
    pub(super) fn update_transfer_button(&self) {
        let side = self.active.get();
        let icon = match side {
            Side::Local => "cargo-upload-symbolic",
            Side::Remote => "cargo-download-symbolic",
        };
        let tip = match self.copy_kind(side) {
            Some(CopyKind::Relay(site)) => i18n_f("Copy Selection to {site}", &[("site", &site)]),
            Some(CopyKind::Download) => i18n("Download Selection"),
            Some(CopyKind::Upload) => i18n("Upload Selection"),
            None if side == Side::Local => i18n("Upload Selection"),
            None => i18n("Download Selection"),
        };
        self.transfer_btn.set_icon_name(icon);
        self.transfer_btn.set_tooltip_text(Some(&tip));
    }
}

enum CopyKind {
    Upload,
    Download,
    /// To another server, named.
    Relay(String),
}
