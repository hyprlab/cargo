//! The main window: the site rail, this computer and the server side by
//! side, the drawer of transfers and console under them, and the status
//! bar at the foot.

mod actions;
mod sites;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::remote::Entry;
use crate::runtime::UiEvent;
use crate::session::{Session, SessionState};
use crate::sites::Site;
use crate::transfer::{self, Direction, Item, Outcome, Request};
use crate::ui::drawer::Drawer;
use crate::ui::pane::{Pane, Side, Source};
use crate::ui::rail::{Rail, RailEvent, RailModel, RailSite};
use crate::ui::statusbar::{StatusBar, Tone};

/// A site's connection, as the window tracks it.
pub struct Conn {
    pub state: SessionState,
    pub session: Option<Session>,
    /// The folder last shown, to come back to.
    pub cwd: Option<String>,
    pub error: Option<String>,
}

pub struct Win {
    pub window: adw::ApplicationWindow,
    pub app: adw::Application,
    title: adw::WindowTitle,
    pub rail: Rc<Rail>,
    pub local: Rc<Pane>,
    pub remote: Rc<Pane>,
    pub drawer: Drawer,
    drawer_paned: gtk::Paned,
    panes: gtk::Paned,
    pub status: StatusBar,
    toasts: adw::ToastOverlay,
    pub sites: RefCell<Vec<Site>>,
    pub conns: RefCell<HashMap<String, Conn>>,
    current: RefCell<Option<String>>,
    active: Cell<Side>,
    busy: RefCell<Option<String>>,
    error: RefCell<Option<String>>,
    drag: RefCell<Option<(Side, Vec<Entry>, String)>>,
    disconnect_btn: gtk::Button,
    sync_btn: gtk::Button,
    transfer_btn: gtk::Button,
    narrow_toggle: adw::ToggleGroup,
    narrow: Cell<bool>,
    pub main_view: adw::ToolbarView,
    /// Which way each job goes, to reload the side it lands on.
    job_dirs: RefCell<HashMap<u64, Direction>>,
    /// Called when the sites change, so an open Settings window follows.
    pub on_sites_changed: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl Win {
    pub fn new(app: &adw::Application) -> Rc<Win> {
        let settings = crate::config::get();
        let window = adw::ApplicationWindow::new(app);
        window.set_title(Some("Cargo"));
        window.set_default_size(settings.window_width, settings.window_height);
        window.set_size_request(360, 400);
        if settings.window_maximized {
            window.maximize();
        }

        let local = Pane::new(Side::Local);
        let remote = Pane::new(Side::Remote);
        let drawer = Drawer::new();
        let status = StatusBar::new();

        // The rail's column: a header of its own so the window can be moved
        // from above it, then the strip.
        let rail_cell: Rc<RefCell<Option<std::rc::Weak<Win>>>> = Rc::new(RefCell::new(None));
        let rc = rail_cell.clone();
        let rail = Rail::new(move |ev| {
            let win = rc.borrow().as_ref().and_then(|w| w.upgrade());
            if let Some(win) = win {
                win.on_rail(ev);
            }
        });
        let rail_header = adw::HeaderBar::new();
        rail_header.set_show_end_title_buttons(false);
        rail_header.set_show_title(false);
        rail_header.add_css_class("rail-header");
        let rail_view = adw::ToolbarView::new();
        rail_view.add_top_bar(&rail_header);
        rail_view.set_content(Some(&rail.root));
        rail_view.add_css_class("rail-pane");

        // The main column.
        let title = adw::WindowTitle::new("Cargo", &i18n("Not connected"));
        let narrow_toggle = adw::ToggleGroup::new();
        for (name, label) in [("local", i18n("This Computer")), ("remote", i18n("Server"))] {
            let t = adw::Toggle::new();
            t.set_name(Some(name));
            t.set_label(Some(&label));
            narrow_toggle.add(t);
        }
        narrow_toggle.set_active_name(Some("remote"));
        let title_stack = gtk::Stack::new();
        title_stack.add_named(&title, Some("title"));
        title_stack.add_named(&narrow_toggle, Some("toggle"));
        title_stack.set_hhomogeneous(false);
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        header.set_title_widget(Some(&title_stack));
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_tooltip_text(Some(&i18n("Main Menu")));
        menu_button.set_primary(true);
        menu_button.set_menu_model(Some(&main_menu()));
        header.pack_end(&menu_button);
        let disconnect_btn = crate::ui::icon_button("network-offline-symbolic", &i18n("Disconnect"));
        disconnect_btn.set_action_name(Some("win.disconnect"));
        disconnect_btn.set_visible(false);
        let sync_btn = crate::ui::icon_button("cargo-sync-symbolic", &i18n("Synchronize…"));
        sync_btn.set_action_name(Some("win.synchronize"));
        sync_btn.set_visible(false);
        header.pack_end(&disconnect_btn);
        header.pack_end(&sync_btn);
        let upload_btn = crate::ui::icon_button("cargo-upload-symbolic", &i18n("Upload or Download Selection"));
        upload_btn.set_action_name(Some("win.transfer"));
        header.pack_start(&upload_btn);
        let new_folder_btn = crate::ui::icon_button("folder-new-symbolic", &i18n("New Folder"));
        new_folder_btn.set_action_name(Some("win.new-folder"));
        header.pack_start(&new_folder_btn);

        let panes = gtk::Paned::new(gtk::Orientation::Horizontal);
        panes.set_start_child(Some(&local.root));
        panes.set_end_child(Some(&remote.root));
        panes.set_resize_start_child(true);
        panes.set_resize_end_child(true);
        panes.set_shrink_start_child(false);
        panes.set_shrink_end_child(false);
        panes.add_css_class("panes");
        let drawer_paned = gtk::Paned::new(gtk::Orientation::Vertical);
        drawer_paned.set_start_child(Some(&panes));
        drawer_paned.set_end_child(Some(&drawer.root));
        drawer_paned.set_resize_end_child(false);
        drawer_paned.set_shrink_end_child(false);
        drawer_paned.set_shrink_start_child(false);
        drawer.root.set_size_request(-1, 120);
        drawer.root.set_visible(settings.drawer_open);
        drawer.show_page(&settings.drawer_page);

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&drawer_paned));
        let main_view = adw::ToolbarView::new();
        main_view.add_top_bar(&header);
        main_view.set_content(Some(&toasts));
        main_view.add_bottom_bar(&status.root);
        main_view.set_bottom_bar_style(adw::ToolbarStyle::Raised);
        main_view.set_reveal_bottom_bars(settings.show_status_bar);
        main_view.set_hexpand(true);

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&rail_view);
        body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        body.append(&main_view);
        window.set_content(Some(&body));

        let win = Rc::new(Win {
            window,
            app: app.clone(),
            title,
            rail,
            local,
            remote,
            drawer,
            drawer_paned,
            panes,
            status,
            toasts,
            sites: RefCell::new(crate::sites::load()),
            conns: RefCell::new(HashMap::new()),
            current: RefCell::new(None),
            active: Cell::new(Side::Remote),
            busy: RefCell::new(None),
            error: RefCell::new(None),
            drag: RefCell::new(None),
            disconnect_btn,
            sync_btn,
            transfer_btn: upload_btn.clone(),
            narrow_toggle,
            narrow: Cell::new(false),
            main_view: main_view.clone(),
            job_dirs: RefCell::new(HashMap::new()),
            on_sites_changed: RefCell::new(Vec::new()),
        });
        *rail_cell.borrow_mut() = Some(Rc::downgrade(&win));
        *win.local.win.borrow_mut() = Rc::downgrade(&win);
        *win.remote.win.borrow_mut() = Rc::downgrade(&win);
        win.wire(&title_stack, &main_view);
        win.active.set(Side::Local);
        win.set_active_side(Side::Remote);
        actions::install(&win);
        win.rebuild_rail();

        let start = if settings.last_local_path.is_empty()
            || !std::path::Path::new(&settings.last_local_path).is_dir()
        {
            crate::paths::home().to_string_lossy().into_owned()
        } else {
            settings.last_local_path.clone()
        };
        win.local.set_source(Source::Local, &start);
        if settings.reconnect_last_site && !settings.last_site.is_empty() {
            let id = settings.last_site.clone();
            if win.sites.borrow().iter().any(|s| s.id == id) {
                win.pick_site(&id);
            }
        }
        win.update_status();
        win
    }

    fn wire(self: &Rc<Self>, title_stack: &gtk::Stack, main_view: &adw::ToolbarView) {
        let me = Rc::downgrade(self);
        self.drawer.close.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.set_drawer(None);
            }
        });
        let me = Rc::downgrade(self);
        self.drawer.toggle.connect_active_name_notify(move |t| {
            if let (Some(me), Some(name)) = (me.upgrade(), t.active_name()) {
                crate::config::update(|s| s.drawer_page = name.to_string());
                me.rebuild_rail();
                if name == "console" {
                    me.drawer.console.grab_focus();
                }
            }
        });
        let me = Rc::downgrade(self);
        self.drawer.transfers.connect_change(move || {
            if let Some(me) = me.upgrade() {
                me.rail.set_transfers_running(me.drawer.transfers.active());
                me.status.set_transfers(me.drawer.transfers.summary());
            }
        });
        let me = Rc::downgrade(self);
        self.drawer.transfers.connect_finished(move |title, outcome, idle| {
            if let Some(me) = me.upgrade() {
                me.transfer_finished(title, outcome, idle);
            }
        });

        // The drawer's height, kept across launches.
        let h = crate::config::get().drawer_height;
        let paned = self.drawer_paned.clone();
        let window = self.window.clone();
        let set_height = move || {
            let total = paned.height();
            if total > 0 {
                paned.set_position((total - h).max(120));
            }
        };
        let sh = set_height.clone();
        self.window.connect_realize(move |_| {
            let sh = sh.clone();
            glib::idle_add_local_once(sh);
        });
        let _ = window;
        let paned = self.drawer_paned.clone();
        let drawer = self.drawer.root.clone();
        self.drawer_paned.connect_position_notify(move |p| {
            if drawer.is_visible() && p.height() > 0 {
                let h = p.height() - p.position();
                if h > 100 {
                    crate::config::update(|s| s.drawer_height = h);
                }
            }
            let _ = &paned;
        });
        let _ = set_height;

        // Half and half the first time.
        let panes = self.panes.clone();
        self.window.connect_realize(move |_| {
            let panes = panes.clone();
            glib::idle_add_local_once(move || {
                if panes.width() > 0 {
                    panes.set_position(panes.width() / 2);
                }
            });
        });

        // One pane at a time under 720sp, the header switching between them.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            720.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(title_stack, "visible-child-name", Some(&"toggle".to_value()));
        let me = Rc::downgrade(self);
        narrow.connect_apply(move |_| {
            if let Some(me) = me.upgrade() {
                me.narrow.set(true);
                me.drawer.set_compact(true);
                me.apply_narrow();
            }
        });
        let me = Rc::downgrade(self);
        narrow.connect_unapply(move |_| {
            if let Some(me) = me.upgrade() {
                me.narrow.set(false);
                me.drawer.set_compact(false);
                me.local.root.set_visible(true);
                me.remote.root.set_visible(true);
            }
        });
        self.window.add_breakpoint(narrow);
        let me = Rc::downgrade(self);
        self.narrow_toggle.connect_active_name_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.apply_narrow();
            }
        });
        let _ = main_view;

        let me = Rc::downgrade(self);
        let leaving = Rc::new(Cell::new(false));
        self.window.connect_close_request(move |w| {
            // Transfers still running: ask first, or they stop half done.
            if let Some(me) = me.upgrade() {
                let running = me.drawer.transfers.active();
                if running > 0 && !leaving.get() {
                    let (w2, leaving) = (w.clone(), leaving.clone());
                    glib::spawn_future_local(async move {
                        let ok = crate::ui::dialogs::confirm(
                            &i18n("Stop Transfers and Quit?"),
                            &ni18n_f(
                                "{n} transfer is still running. Files it was writing are left incomplete.",
                                "{n} transfers are still running. Files they were writing are left incomplete.",
                                running,
                                &[("n", &running.to_string())],
                            ),
                            &i18n("Quit"),
                            true,
                        )
                        .await;
                        if ok {
                            leaving.set(true);
                            w2.close();
                        }
                    });
                    return glib::Propagation::Stop;
                }
            }
            let (width, height) = w.default_size();
            let max = w.is_maximized();
            crate::config::update(|s| {
                if !max {
                    s.window_width = width;
                    s.window_height = height;
                }
                s.window_maximized = max;
            });
            if let Some(me) = me.upgrade() {
                me.conns.borrow_mut().clear();
            }
            glib::Propagation::Proceed
        });
    }

    fn apply_narrow(&self) {
        if !self.narrow.get() {
            return;
        }
        let remote = self.narrow_toggle.active_name().as_deref() != Some("local");
        self.local.root.set_visible(!remote);
        self.remote.root.set_visible(remote);
    }

    /// A UI event from the runtime.
    pub fn handle_event(self: &Rc<Self>, ev: UiEvent) {
        match ev {
            UiEvent::Console(line) => self.drawer.console.push(line),
            UiEvent::Transfer(t) => {
                match &t {
                    transfer::TransferEvent::Added { id, direction, .. } => {
                        self.job_dirs.borrow_mut().insert(*id, *direction);
                    }
                    transfer::TransferEvent::Finished { id, outcome } => {
                        if matches!(outcome, Outcome::Done | Outcome::Partial(_)) {
                            let dir = self.job_dirs.borrow().get(id).copied();
                            match dir {
                                Some(Direction::Upload) => self.remote.reload(),
                                Some(Direction::Download) => self.local.reload(),
                                _ => {
                                    self.remote.reload();
                                    self.local.reload();
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.drawer.transfers.handle(t);
            }
            UiEvent::Prompt(p) => crate::ui::prompts::ask(p),
            UiEvent::Session { site_id, state } => {
                if let Some(c) = self.conns.borrow_mut().get_mut(&site_id) {
                    c.state = state;
                    if state == SessionState::Closed {
                        c.session = None;
                    }
                }
                self.rebuild_rail();
                self.update_status();
            }
            UiEvent::EditSynced { name, error } => match error {
                None => self.set_status_note(&i18n_f("Saved “{name}” to the server", &[("name", &name)])),
                Some(e) => self.report_error(&i18n_f(
                    "Could not save “{name}” to the server: {reason}",
                    &[("name", &name), ("reason", &e)],
                )),
            },
        }
    }

    pub fn rebuild_rail(&self) {
        let settings = crate::config::get();
        let conns = self.conns.borrow();
        let model = RailModel {
            sites: self
                .sites
                .borrow()
                .iter()
                .map(|s| RailSite {
                    id: s.id.clone(),
                    name: s.display_name(),
                    address: s.address(),
                    initials: s.initials(),
                    emoji: s.emoji.clone(),
                    color: s.color.clone(),
                    state: conns.get(&s.id).map(|c| c.state),
                    transient: s.transient,
                    ssh: s.protocol == crate::remote::Protocol::Sftp,
                })
                .collect(),
            picked: self.current.borrow().clone(),
            transfers_running: self.drawer.transfers.active(),
            drawer: self.drawer.root.is_visible().then(|| self.drawer.page()),
            status_dots: settings.rail_status_dots,
        };
        drop(conns);
        self.rail.rebuild(&model);
    }

    fn on_rail(self: &Rc<Self>, ev: RailEvent) {
        match ev {
            RailEvent::QuickConnect => crate::ui::quick_connect::open(self),
            RailEvent::Pick(id) => self.pick_site(&id),
            RailEvent::AddSite => self.add_site_dialog(),
            RailEvent::Transfers => self.toggle_drawer("transfers"),
            RailEvent::Console => self.toggle_drawer("console"),
            RailEvent::Settings => crate::ui::prefs::open(self, None),
            RailEvent::Connect(id) => self.pick_site(&id),
            RailEvent::Disconnect(id) => self.disconnect(&id),
            RailEvent::Edit(id) => self.edit_site_dialog(&id),
            RailEvent::Duplicate(id) => self.duplicate_site(&id),
            RailEvent::MoveUp(id) => self.move_site(&id, -1),
            RailEvent::MoveDown(id) => self.move_site(&id, 1),
            RailEvent::Remove(id) => self.remove_site_confirm(&id),
            RailEvent::Save(id) => self.save_transient(&id),
            RailEvent::Terminal(id) => self.open_terminal(&id),
            RailEvent::ShowConsole(id) => {
                let conn = self
                    .conns
                    .borrow()
                    .get(&id)
                    .and_then(|c| c.session.as_ref().map(|s| s.console.conn()));
                self.set_drawer(Some("console"));
                if let Some(conn) = conn {
                    self.drawer.console.show_conn(conn);
                }
            }
        }
    }

    /// Open the drawer on `page`, or close it when it already shows it.
    pub fn toggle_drawer(&self, page: &str) {
        if self.drawer.root.is_visible() && self.drawer.page() == page {
            self.set_drawer(None);
        } else {
            self.set_drawer(Some(page));
        }
    }

    pub fn set_drawer(&self, page: Option<&str>) {
        match page {
            Some(p) => {
                self.drawer.show_page(p);
                self.drawer.root.set_visible(true);
                let h = crate::config::get().drawer_height;
                let total = self.drawer_paned.height();
                if total > 0 {
                    self.drawer_paned.set_position((total - h).max(160));
                }
            }
            None => self.drawer.root.set_visible(false),
        }
        let open = page.is_some();
        crate::config::update(|s| s.drawer_open = open);
        self.rebuild_rail();
    }

    pub fn current_site(&self) -> Option<Site> {
        let id = self.current.borrow().clone()?;
        self.sites.borrow().iter().find(|s| s.id == id).cloned()
    }

    pub fn site(&self, id: &str) -> Option<Site> {
        self.sites.borrow().iter().find(|s| s.id == id).cloned()
    }

    /// Show a site in the server pane, connecting first if need be.
    pub fn pick_site(self: &Rc<Self>, id: &str) {
        let Some(site) = self.site(id) else { return };
        // Leaving a site: remember its folder.
        if let Some(prev) = self.current.borrow().clone() {
            if prev != id {
                let cwd = self.remote.cwd();
                if let Some(c) = self.conns.borrow_mut().get_mut(&prev) {
                    if !cwd.is_empty() {
                        c.cwd = Some(cwd);
                    }
                }
            }
        }
        *self.current.borrow_mut() = Some(id.to_string());
        if self.narrow.get() {
            self.narrow_toggle.set_active_name(Some("remote"));
        }
        let existing = self
            .conns
            .borrow()
            .get(id)
            .map(|c| (c.state, c.session.clone(), c.cwd.clone(), c.error.clone()));
        match existing {
            Some((_, Some(session), cwd, _)) => {
                let path = cwd.unwrap_or_else(|| start_path(&site, &session));
                self.remote.set_source(
                    Source::Remote { site_id: site.id.clone(), session },
                    &path,
                );
            }
            Some((SessionState::Connecting, None, _, _)) => {
                self.remote.show_connecting(&site.display_name());
            }
            _ => self.connect(site),
        }
        self.after_pick();
    }

    fn after_pick(&self) {
        self.update_title();
        self.rebuild_rail();
        self.update_status();
        if let Some(id) = self.current.borrow().clone() {
            if self.site(&id).is_some_and(|s| !s.transient) {
                crate::config::update(|s| s.last_site = id.clone());
            }
        }
    }

    fn connect(self: &Rc<Self>, site: Site) {
        let id = site.id.clone();
        self.conns.borrow_mut().insert(
            id.clone(),
            Conn { state: SessionState::Connecting, session: None, cwd: None, error: None },
        );
        self.remote.show_connecting(&site.display_name());
        let me = self.clone();
        glib::spawn_future_local(async move {
            let s = site.clone();
            let result = crate::runtime::run(Session::open(s, crate::runtime::UiPrompter::shared())).await;
            // Disconnected while connecting: drop what came back.
            if !me.conns.borrow().contains_key(&id) {
                return;
            }
            let showing = me.current.borrow().as_deref() == Some(id.as_str());
            match result {
                Ok(session) => {
                    if let Some(c) = me.conns.borrow_mut().get_mut(&id) {
                        c.state = SessionState::Connected;
                        c.session = Some(session.clone());
                        c.error = None;
                    }
                    if showing {
                        let path = start_path(&site, &session);
                        me.remote.set_source(Source::Remote { site_id: id.clone(), session }, &path);
                        if !site.local_path.is_empty() {
                            let lp = crate::sites::expand_home(&site.local_path);
                            if std::path::Path::new(&lp).is_dir() {
                                me.local.go(&lp);
                            }
                        }
                    }
                }
                Err(e) if e.kind == crate::remote::ErrorKind::Cancelled => {
                    me.conns.borrow_mut().remove(&id);
                    if showing {
                        me.remote.show_disconnected();
                        *me.current.borrow_mut() = None;
                    }
                    me.drop_transient(&id);
                }
                Err(e) => {
                    if let Some(c) = me.conns.borrow_mut().get_mut(&id) {
                        c.state = SessionState::Failed;
                        c.error = Some(e.message.clone());
                    }
                    if showing {
                        me.remote.show_failed(&e.message);
                        me.report_error(&i18n_f(
                            "Could not connect to {site}: {reason}",
                            &[("site", &site.display_name()), ("reason", &e.message)],
                        ));
                    }
                }
            }
            me.update_title();
            me.rebuild_rail();
            me.update_status();
        });
        self.update_title();
    }

    /// Try the site on screen again after a failure.
    pub fn reconnect(self: &Rc<Self>) {
        let Some(site) = self.current_site() else { return };
        self.conns.borrow_mut().remove(&site.id);
        *self.error.borrow_mut() = None;
        self.connect(site);
        self.rebuild_rail();
    }

    pub fn disconnect(self: &Rc<Self>, id: &str) {
        self.conns.borrow_mut().remove(id);
        crate::transfer::pool::forget(id);
        if self.current.borrow().as_deref() == Some(id) {
            self.remote.show_disconnected();
            *self.current.borrow_mut() = None;
        }
        self.drop_transient(id);
        self.update_title();
        self.rebuild_rail();
        self.update_status();
    }

    fn update_title(&self) {
        match self.current_site() {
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
                let live = matches!(state, Some(SessionState::Connected | SessionState::Reconnecting));
                self.disconnect_btn.set_visible(state.is_some());
                self.sync_btn.set_visible(live);
            }
            None => {
                self.title.set_title("Cargo");
                self.title.set_subtitle(&i18n("Not connected"));
                self.disconnect_btn.set_visible(false);
                self.sync_btn.set_visible(false);
            }
        }
    }

    pub fn set_active_side(&self, side: Side) {
        if self.active.get() == side {
            return;
        }
        self.active.set(side);
        let (icon, tip) = match side {
            Side::Local => ("cargo-upload-symbolic", i18n("Upload Selection")),
            Side::Remote => ("cargo-download-symbolic", i18n("Download Selection")),
        };
        self.transfer_btn.set_icon_name(icon);
        self.transfer_btn.set_tooltip_text(Some(&tip));
        for (pane, s) in [(&self.local, Side::Local), (&self.remote, Side::Remote)] {
            if s == side {
                pane.root.add_css_class("active-pane");
            } else {
                pane.root.remove_css_class("active-pane");
            }
        }
        self.update_status();
    }

    pub fn active_pane(&self) -> Rc<Pane> {
        match self.active.get() {
            Side::Local => self.local.clone(),
            Side::Remote => self.remote.clone(),
        }
    }

    pub fn pane(&self, side: Side) -> Rc<Pane> {
        match side {
            Side::Local => self.local.clone(),
            Side::Remote => self.remote.clone(),
        }
    }

    pub fn pane_loaded(&self, side: Side, path: &str) {
        *self.error.borrow_mut() = None;
        if side == Side::Remote {
            if let Some(id) = self.current.borrow().clone() {
                if let Some(c) = self.conns.borrow_mut().get_mut(&id) {
                    c.cwd = Some(path.to_string());
                }
            }
        }
        self.update_status();
    }

    /// Something in a pane's folder changed: if the other pane shows the
    /// same folder of the same place, it follows.
    pub fn folder_changed(&self, _side: Side) {
        self.update_status();
    }

    pub fn report_error(&self, msg: &str) {
        *self.error.borrow_mut() = Some(msg.to_string());
        self.update_status();
    }

    /// A passing note in the status bar, replaced by the next update.
    pub fn set_status_note(&self, msg: &str) {
        self.status.set(msg, Tone::Plain);
    }

    pub fn set_busy(&self, msg: &str) {
        *self.busy.borrow_mut() = Some(msg.to_string());
        self.update_status();
    }

    pub fn clear_busy(&self) {
        *self.busy.borrow_mut() = None;
        self.update_status();
    }

    /// Say what the app is doing, or what the active pane holds.
    pub fn update_status(&self) {
        if let Some(b) = self.busy.borrow().clone() {
            self.status.set(&b, Tone::Busy);
            return;
        }
        if let Some(site) = self.current_site() {
            let state = self.conns.borrow().get(&site.id).map(|c| c.state);
            match state {
                Some(SessionState::Connecting) => {
                    self.status.set(&i18n_f("Connecting to {site}", &[("site", &site.address())]), Tone::Busy);
                    return;
                }
                Some(SessionState::Reconnecting) => {
                    self.status.set(&i18n_f("Reconnecting to {site}", &[("site", &site.address())]), Tone::Busy);
                    return;
                }
                _ => {}
            }
        }
        if let Some(e) = self.error.borrow().clone() {
            self.status.set(&e, Tone::Error);
            return;
        }
        let pane = self.active_pane();
        if !pane.is_connected() {
            self.status.set(&i18n("Not connected"), Tone::Plain);
            return;
        }
        let place = match pane.side {
            Side::Local => i18n("This computer"),
            Side::Remote => self.current_site().map(|s| s.display_name()).unwrap_or_default(),
        };
        let (shown, selected, bytes) = pane.counts();
        let mut text = format!(
            "{place}: {}",
            ni18n_f("{n} item", "{n} items", shown, &[("n", &shown.to_string())])
        );
        if selected > 0 {
            text.push_str(", ");
            text.push_str(&ni18n_f(
                "{n} selected",
                "{n} selected",
                selected as u32,
                &[("n", &selected.to_string())],
            ));
            if bytes > 0 {
                text.push_str(&format!(" ({})", crate::ui::format_size(bytes)));
            }
        }
        self.status.set(&text, Tone::Plain);
    }

    pub fn toast(&self, msg: &str) {
        self.toasts.add_toast(adw::Toast::new(msg));
    }

    fn transfer_finished(&self, title: &str, outcome: &Outcome, idle: bool) {
        match outcome {
            Outcome::Failed(m) | Outcome::Partial(m) => {
                self.report_error(&i18n_f("{name}: {reason}", &[("name", title), ("reason", m)]));
            }
            _ => {}
        }
        if idle && crate::config::get().notify_when_done && !self.window.is_active() {
            let n = gio::Notification::new(&i18n("Transfers Finished"));
            n.set_body(Some(&match outcome {
                Outcome::Done => i18n_f("“{name}” is done.", &[("name", title)]),
                Outcome::Failed(m) | Outcome::Partial(m) => m.clone(),
                Outcome::Cancelled => i18n("Stopped"),
            }));
            self.app.send_notification(Some("transfers"), &n);
        }
    }

    // Transfers between the panes.

    /// Send the selection of `side` to the other pane's folder.
    pub fn transfer_selection(self: &Rc<Self>, side: Side) {
        let Some(site) = self.current_site() else { return };
        if !self.remote.is_connected() {
            return;
        }
        let pane = self.pane(side);
        let sel = pane.selected();
        if sel.is_empty() {
            return;
        }
        let items: Vec<Item> = sel
            .iter()
            .map(|e| Item {
                local: std::path::PathBuf::from(self.local.path_of(&e.name)),
                remote: self.remote.path_of(&e.name),
                is_dir: e.is_dir,
            })
            .collect();
        let dir = if side == Side::Local { Direction::Upload } else { Direction::Download };
        transfer::enqueue(Request::copy(&site, dir, items));
    }

    /// Upload files dropped on the server pane.
    pub fn upload_paths(self: &Rc<Self>, paths: Vec<std::path::PathBuf>) {
        let Some(site) = self.current_site() else { return };
        let items: Vec<Item> = paths
            .into_iter()
            .filter_map(|p| {
                let name = p.file_name()?.to_string_lossy().into_owned();
                Some(Item { is_dir: p.is_dir(), remote: self.remote.path_of(&name), local: p })
            })
            .collect();
        if !items.is_empty() {
            transfer::enqueue(Request::copy(&site, Direction::Upload, items));
        }
    }

    pub fn set_drag(&self, side: Side, entries: Vec<Entry>) {
        let dir = self.pane(side).cwd();
        *self.drag.borrow_mut() = Some((side, entries, dir));
    }

    pub fn drag_from(&self) -> Option<Side> {
        self.drag.borrow().as_ref().map(|(s, _, _)| *s)
    }

    /// Download what was dragged from the server pane into this computer's
    /// folder.
    pub fn transfer_drag(self: &Rc<Self>) {
        let Some((Side::Remote, entries, dir)) = self.drag.borrow_mut().take() else { return };
        let Some(site) = self.current_site() else { return };
        let items: Vec<Item> = entries
            .iter()
            .map(|e| Item {
                local: std::path::PathBuf::from(self.local.path_of(&e.name)),
                remote: crate::remote::path::join(&dir, &e.name),
                is_dir: e.is_dir,
            })
            .collect();
        transfer::enqueue(Request::copy(&site, Direction::Download, items));
    }

    /// A file was double-clicked (or Enter pressed on it).
    pub fn activate_file(self: &Rc<Self>, side: Side, entry: Entry) {
        match side {
            Side::Local => self.local.open_selected(),
            Side::Remote => match crate::config::get().remote_double_click {
                crate::config::DoubleClick::Download => self.transfer_selection(Side::Remote),
                crate::config::DoubleClick::Edit => self.edit_remote(entry),
                crate::config::DoubleClick::Nothing => {}
            },
        }
    }

    /// Sign in to an SFTP site with ssh in the desktop's terminal, in the
    /// folder the server pane shows when it shows that site.
    fn open_terminal(&self, id: &str) {
        let Some(site) = self.site(id) else { return };
        let quote = |s: &str| glib::shell_quote(s).to_string_lossy().into_owned();
        let mut cmd = String::from("ssh");
        if site.port != 0 && site.port != 22 {
            cmd.push_str(&format!(" -p {}", site.port));
        }
        if site.auth == crate::remote::AuthMethod::KeyFile && !site.key_path.is_empty() {
            cmd.push_str(&format!(" -i {}", quote(&crate::sites::expand_home(&site.key_path))));
        }
        let target = if site.user.is_empty() { site.host.clone() } else { format!("{}@{}", site.user, site.host) };
        let showing = self.current.borrow().as_deref() == Some(id);
        let dir = if showing { self.remote.cwd() } else { site.remote_path.clone() };
        if dir.is_empty() {
            cmd.push_str(&format!(" {}", quote(&target)));
        } else {
            let remote_cmd = format!("cd {} && exec $SHELL -l", quote(&dir));
            cmd.push_str(&format!(" -t {} {}", quote(&target), quote(&remote_cmd)));
        }
        match gio::AppInfo::create_from_commandline(&cmd, Some("ssh"), gio::AppInfoCreateFlags::NEEDS_TERMINAL) {
            Ok(app) => {
                if let Err(e) = app.launch(&[], gio::AppLaunchContext::NONE) {
                    self.report_error(&i18n_f("Could not open a terminal: {reason}", &[("reason", &e.to_string())]));
                }
            }
            Err(e) => self.report_error(&i18n_f("Could not open a terminal: {reason}", &[("reason", &e.to_string())])),
        }
    }

    pub fn edit_remote(self: &Rc<Self>, entry: Entry) {
        if entry.is_dir {
            return;
        }
        let Some(site) = self.current_site() else { return };
        let path = self.remote.path_of(&entry.name);
        crate::ui::edit::open(self, site, path, entry);
    }
}

/// Where a site's server pane opens.
fn start_path(site: &Site, session: &Session) -> String {
    if site.remote_path.trim().is_empty() {
        session.home.clone()
    } else {
        site.remote_path.trim().to_string()
    }
}

fn main_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let first = gio::Menu::new();
    first.append(Some(&i18n("Quick Connect…")), Some("win.quick-connect"));
    first.append(Some(&i18n("Add Site…")), Some("win.add-site"));
    menu.append_section(None, &first);
    let second = gio::Menu::new();
    second.append(Some(&i18n("Synchronize…")), Some("win.synchronize"));
    second.append(Some(&i18n("Show Hidden Files")), Some("win.show-hidden"));
    second.append(Some(&i18n("Show Status Bar")), Some("win.show-status-bar"));
    menu.append_section(None, &second);
    let third = gio::Menu::new();
    third.append(Some(&i18n("Settings")), Some("win.preferences"));
    third.append(Some(&i18n("Keyboard Shortcuts")), Some("win.show-help-overlay"));
    third.append(Some(&i18n("About Cargo")), Some("win.about"));
    menu.append_section(None, &third);
    menu
}
