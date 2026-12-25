//! A file pane: a folder's contents in a sortable list, with its path bar,
//! history and filter. Either pane shows this computer or a server: the
//! left one starts on this computer and the right one on the site picked
//! in the rail. Both are the same widget over a [`Source`], and what a pane
//! does follows what it shows, not where it sits.

mod dnd;
mod menu;
mod pathbar;
mod view;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::i18n::{i18n, i18n_f};
use crate::remote::local::LocalBackend;
use crate::remote::{path, Backend, Entry, Result};
use crate::runtime;
use crate::session::Session;
use crate::ui::window::Win;

pub use view::{folders_first_changed, Row};

/// Where a pane sits: `Local` is the left one, `Remote` the right one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Local,
    Remote,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        }
    }
}

/// What a pane lists.
#[derive(Clone)]
pub enum Source {
    /// The server pane with no site on it.
    None,
    Local,
    Remote { site_id: String, session: Session },
}

pub struct Pane {
    pub side: Side,
    pub root: gtk::Box,
    stack: gtk::Stack,
    status_page: adw::StatusPage,
    pub view: gtk::ColumnView,
    pub store: gio::ListStore,
    pub selection: gtk::MultiSelection,
    filter: gtk::CustomFilter,
    filter_text: Rc<RefCell<String>>,
    pathbar: pathbar::PathBar,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    loading: gtk::Revealer,
    source: RefCell<Source>,
    cwd: RefCell<String>,
    back: RefCell<Vec<String>>,
    fwd: RefCell<Vec<String>>,
    /// Counts loads, so an answer to an older one is dropped.
    seq: Cell<u64>,
    pub win: RefCell<Weak<Win>>,
    /// The last load failed: the status bar says why.
    pub error: RefCell<Option<String>>,
    /// Where the last right click landed, for the menu to point at.
    menu_at: Cell<(f64, f64)>,
    /// The folder the rows on screen came from. It trails `cwd` while a
    /// new folder loads, and every path built from a row uses it, so an
    /// action in that moment lands where the row really is.
    shown_dir: RefCell<String>,
}

impl Pane {
    pub fn new(side: Side) -> Rc<Pane> {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let filter_text = Rc::new(RefCell::new(String::new()));
        let ft = filter_text.clone();
        let filter = gtk::CustomFilter::new(move |obj| {
            let row = obj.downcast_ref::<glib::BoxedAnyObject>().map(|b| b.borrow::<Row>().clone());
            let Some(row) = row else { return false };
            if row.entry.is_hidden() && !crate::config::with(|s| s.show_hidden) {
                return false;
            }
            let needle = ft.borrow();
            needle.is_empty() || row.lower.contains(needle.as_str())
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let (view, sorted) = view::build(side, &filtered);
        let selection = gtk::MultiSelection::new(Some(sorted));
        view.set_model(Some(&selection));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("file-pane");
        let pathbar = pathbar::PathBar::new();
        if side == Side::Local {
            root.add_css_class("local");
            pathbar.root.add_css_class("local");
        }
        root.append(&pathbar.root);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some(&i18n("Filter by name")));
        search_entry.set_hexpand(true);
        let search_bar = gtk::SearchBar::new();
        search_bar.set_child(Some(&search_entry));
        search_bar.connect_entry(&search_entry);
        search_bar.set_show_close_button(true);
        root.append(&search_bar);

        let loading = gtk::Revealer::new();
        loading.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("osd");
        bar.add_css_class("pane-loading");
        loading.set_child(Some(&bar));
        loading.set_valign(gtk::Align::Start);
        loading.set_can_target(false);
        let pulse = bar.clone();
        let rev = loading.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            if rev.reveals_child() {
                pulse.pulse();
            }
            glib::ControlFlow::Continue
        });

        let scroller = gtk::ScrolledWindow::new();
        scroller.set_vexpand(true);
        scroller.set_child(Some(&view));
        let status_page = adw::StatusPage::new();
        status_page.add_css_class("compact");
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("list"));
        stack.add_named(&status_page, Some("status"));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.add_overlay(&loading);
        overlay.set_vexpand(true);
        root.append(&overlay);

        let pane = Rc::new(Pane {
            side,
            root,
            stack,
            status_page,
            view,
            store,
            selection,
            filter,
            filter_text,
            pathbar,
            search_bar,
            search_entry,
            loading,
            source: RefCell::new(if side == Side::Local { Source::Local } else { Source::None }),
            cwd: RefCell::new(String::new()),
            back: RefCell::new(Vec::new()),
            fwd: RefCell::new(Vec::new()),
            seq: Cell::new(0),
            win: RefCell::new(Weak::new()),
            error: RefCell::new(None),
            menu_at: Cell::new((0.0, 0.0)),
            shown_dir: RefCell::new(String::new()),
        });
        pane.wire();
        let target = if side == Side::Local { "local" } else { "remote" };
        pane.pathbar.disconnect.set_action_name(Some("win.disconnect-side"));
        pane.pathbar.disconnect.set_action_target_value(Some(&target.to_variant()));
        pane.pathbar.switch.set_action_name(Some("win.switch-side"));
        pane.pathbar.switch.set_action_target_value(Some(&target.to_variant()));
        if side == Side::Remote {
            pane.show_disconnected();
        }
        pane
    }

    fn wire(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        self.pathbar.connect_go(move |p| {
            if let Some(me) = me.upgrade() {
                me.go(p);
            }
        });
        let me = Rc::downgrade(self);
        self.pathbar.back.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.go_back();
            }
        });
        let me = Rc::downgrade(self);
        self.pathbar.forward.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.go_forward();
            }
        });
        let me = Rc::downgrade(self);
        self.pathbar.refresh.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.reload();
            }
        });
        let me = Rc::downgrade(self);
        self.search_entry.connect_search_changed(move |e| {
            if let Some(me) = me.upgrade() {
                *me.filter_text.borrow_mut() = e.text().to_lowercase();
                me.filter.changed(gtk::FilterChange::Different);
                me.notify_status();
            }
        });
        let me = Rc::downgrade(self);
        self.view.connect_activate(move |_, pos| {
            if let Some(me) = me.upgrade() {
                me.activate(pos);
            }
        });
        let me = Rc::downgrade(self);
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(me) = me.upgrade() {
                me.notify_status();
            }
        });
        let focus = gtk::EventControllerFocus::new();
        let me = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(me) = me.upgrade() {
                if let Some(win) = me.win.borrow().upgrade() {
                    win.set_active_side(me.side);
                }
            }
        });
        self.root.add_controller(focus);
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = Rc::downgrade(self);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(me) = me.upgrade() {
                if let Some(win) = me.win.borrow().upgrade() {
                    win.set_active_side(me.side);
                }
            }
        });
        self.root.add_controller(click);
        menu::install(self);
    }

    pub fn source(&self) -> Source {
        self.source.borrow().clone()
    }

    pub fn cwd(&self) -> String {
        self.cwd.borrow().clone()
    }

    pub fn is_connected(&self) -> bool {
        !matches!(*self.source.borrow(), Source::None)
    }

    /// Whether the pane shows this computer's files.
    pub fn is_local(&self) -> bool {
        matches!(*self.source.borrow(), Source::Local)
    }

    /// The site the pane shows, once connected.
    pub fn site_id(&self) -> Option<String> {
        match &*self.source.borrow() {
            Source::Remote { site_id, .. } => Some(site_id.clone()),
            _ => None,
        }
    }

    /// The path bar's server buttons, as the window sees them: the switch
    /// between this computer and a server (its icon and tooltip, or None to
    /// hide it), and Disconnect.
    pub fn set_server_buttons(&self, switch: Option<(&str, &str)>, disconnect: bool) {
        let b = &self.pathbar.switch;
        match switch {
            Some((icon, tip)) => {
                b.set_icon_name(icon);
                b.set_tooltip_text(Some(tip));
                b.set_visible(true);
            }
            None => b.set_visible(false),
        }
        self.pathbar.disconnect.set_visible(disconnect);
    }

    /// Fit the path bar and its menu to what the pane shows now.
    fn follow_source(&self) {
        let local = self.is_local();
        self.pathbar.set_local(local);
        self.pathbar.menu.set_menu_model(Some(&menu::folder_menu(local)));
    }

    pub fn session(&self) -> Option<Session> {
        match &*self.source.borrow() {
            Source::Remote { session, .. } => Some(session.clone()),
            _ => None,
        }
    }

    /// Point the pane at a source and a folder; history starts afresh.
    pub fn set_source(self: &Rc<Self>, source: Source, path: &str) {
        *self.source.borrow_mut() = source;
        self.follow_source();
        self.back.borrow_mut().clear();
        self.fwd.borrow_mut().clear();
        self.cwd.borrow_mut().clear();
        self.shown_dir.borrow_mut().clear();
        if matches!(*self.source.borrow(), Source::None) {
            self.show_disconnected();
            return;
        }
        self.go(path);
    }

    /// The server pane with nothing to show.
    /// Forget what the pane showed: a load still on its way is dropped
    /// when it lands, and nothing acts on the old source.
    fn detach(&self) {
        *self.source.borrow_mut() = Source::None;
        self.seq.set(self.seq.get() + 1);
        self.shown_dir.borrow_mut().clear();
        self.cwd.borrow_mut().clear();
        self.back.borrow_mut().clear();
        self.fwd.borrow_mut().clear();
        self.pathbar.set_path(None);
        self.pathbar.set_enabled(false);
        self.follow_source();
    }

    pub fn show_disconnected(&self) {
        self.detach();
        self.store.remove_all();
        self.cwd.borrow_mut().clear();
        self.pathbar.set_path(None);
        self.pathbar.set_enabled(false);
        self.status_page.set_icon_name(Some("cargo-server-symbolic"));
        self.status_page.set_title(&i18n("No Server"));
        self.status_page
            .set_description(Some(&i18n("Pick a site in the rail, or connect to a new server.")));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_halign(gtk::Align::Center);
        let quick = gtk::Button::with_label(&i18n("Quick Connect"));
        quick.add_css_class("pill");
        quick.add_css_class("suggested-action");
        quick.set_action_name(Some("win.quick-connect"));
        let add = gtk::Button::with_label(&i18n("Add Site"));
        add.add_css_class("pill");
        add.set_action_name(Some("win.add-site"));
        buttons.append(&quick);
        buttons.append(&add);
        self.status_page.set_child(Some(&buttons));
        self.stack.set_visible_child_name("status");
        self.loading.set_reveal_child(false);
        self.notify_status();
    }

    /// A connection on its way: the pane says so until it is listed.
    pub fn show_connecting(&self, name: &str) {
        self.detach();
        self.loading.set_reveal_child(false);
        self.store.remove_all();
        self.status_page.set_icon_name(Some("cargo-server-symbolic"));
        self.status_page.set_title(&i18n_f("Connecting to {name}", &[("name", name)]));
        self.status_page.set_description(None);
        let spinner = adw::Spinner::new();
        spinner.set_size_request(32, 32);
        self.status_page.set_child(Some(&spinner));
        self.stack.set_visible_child_name("status");
    }

    /// The connection failed: why, and a way to try again.
    pub fn show_failed(&self, message: &str) {
        self.detach();
        self.store.remove_all();
        self.status_page.set_icon_name(Some("network-error-symbolic"));
        self.status_page.set_title(&i18n("Could Not Connect"));
        self.status_page.set_description(Some(message));
        let retry = gtk::Button::with_label(&i18n("Try Again"));
        retry.add_css_class("pill");
        retry.set_halign(gtk::Align::Center);
        let side = if self.side == Side::Local { "local" } else { "remote" };
        retry.set_action_name(Some("win.reconnect-side"));
        retry.set_action_target_value(Some(&side.to_variant()));
        // Either pane can go back to this computer instead.
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_halign(gtk::Align::Center);
        retry.add_css_class("suggested-action");
        let home = gtk::Button::with_label(&i18n("Show This Computer"));
        home.add_css_class("pill");
        home.set_action_name(Some("win.show-local"));
        home.set_action_target_value(Some(&side.to_variant()));
        buttons.append(&retry);
        buttons.append(&home);
        self.status_page.set_child(Some(&buttons));
        self.stack.set_visible_child_name("status");
        self.loading.set_reveal_child(false);
    }

    /// Open a folder, remembering where we were.
    pub fn go(self: &Rc<Self>, path: &str) {
        let target = if self.is_local() {
            path.to_string()
        } else {
            path::normalize(path)
        };
        let current = self.cwd();
        if !current.is_empty() && current != target {
            self.back.borrow_mut().push(current);
            self.fwd.borrow_mut().clear();
        }
        self.load(target);
    }

    pub fn go_back(self: &Rc<Self>) {
        let Some(prev) = self.back.borrow_mut().pop() else { return };
        self.fwd.borrow_mut().push(self.cwd());
        self.load(prev);
    }

    pub fn go_forward(self: &Rc<Self>) {
        let Some(next) = self.fwd.borrow_mut().pop() else { return };
        self.back.borrow_mut().push(self.cwd());
        self.load(next);
    }

    pub fn go_up(self: &Rc<Self>) {
        let cwd = self.cwd();
        if cwd.is_empty() || cwd == "/" {
            return;
        }
        let parent = path::parent(&cwd);
        self.go(&parent);
    }

    pub fn reload(self: &Rc<Self>) {
        let cwd = self.cwd();
        if !cwd.is_empty() {
            self.load(cwd);
        }
    }

    pub fn toggle_filter(&self) {
        let on = !self.search_bar.is_search_mode();
        self.search_bar.set_search_mode(on);
        if on {
            self.search_entry.grab_focus();
        }
    }

    pub fn edit_location(&self) {
        self.pathbar.edit();
    }

    pub fn focus_list(&self) {
        self.view.grab_focus();
    }

    /// List `path` and show it, keeping the selection by name when it is
    /// the folder already shown.
    pub fn load(self: &Rc<Self>, path: String) {
        let seq = self.seq.get() + 1;
        self.seq.set(seq);
        let same = self.cwd() == path;
        let keep: Vec<String> = if same {
            self.selected().into_iter().map(|e| e.name).collect()
        } else {
            Vec::new()
        };
        if !same {
            self.selection.unselect_all();
        }
        *self.cwd.borrow_mut() = path.clone();
        self.pathbar.set_path(Some(&path));
        self.pathbar.set_enabled(true);
        self.update_nav();
        self.loading.set_reveal_child(true);
        let source = self.source();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let result = list_source(&source, &path).await;
            if me.seq.get() != seq {
                return;
            }
            me.loading.set_reveal_child(false);
            match result {
                Ok(entries) => {
                    *me.error.borrow_mut() = None;
                    *me.shown_dir.borrow_mut() = path.clone();
                    me.fill(entries, &keep);
                    if me.is_local() {
                        crate::config::update(|s| s.last_local_path = path.clone());
                    }
                    if let Some(win) = me.win.borrow().upgrade() {
                        win.pane_loaded(me.side, &path);
                    }
                }
                Err(e) => {
                    let msg = i18n_f(
                        "Could not open “{path}”: {reason}",
                        &[("path", &path), ("reason", &e.message)],
                    );
                    *me.error.borrow_mut() = Some(msg.clone());
                    if me.store.n_items() == 0 || !same {
                        me.store.remove_all();
                        me.status_page.set_icon_name(Some("dialog-error-symbolic"));
                        me.status_page.set_title(&i18n("Folder Not Available"));
                        me.status_page.set_description(Some(&e.message));
                        me.status_page.set_child(None::<&gtk::Widget>);
                        me.stack.set_visible_child_name("status");
                    }
                    if let Some(win) = me.win.borrow().upgrade() {
                        win.report_error(&msg);
                    }
                }
            }
            me.notify_status();
        });
    }

    fn fill(&self, entries: Vec<Entry>, keep: &[String]) {
        let rows: Vec<glib::BoxedAnyObject> = entries
            .into_iter()
            .filter(|e| e.name != "." && e.name != "..")
            .map(|e| glib::BoxedAnyObject::new(Row::new(e)))
            .collect();
        self.store.splice(0, self.store.n_items(), &rows);
        self.stack.set_visible_child_name("list");
        if self.store.n_items() == 0 {
            self.status_page.set_icon_name(Some("folder-symbolic"));
            self.status_page.set_title(&i18n("Folder Is Empty"));
            self.status_page.set_description(None);
            self.status_page.set_child(None::<&gtk::Widget>);
            self.stack.set_visible_child_name("status");
        }
        if !keep.is_empty() {
            let n = self.selection.n_items();
            for i in 0..n {
                if let Some(row) = self.row_at(i) {
                    if keep.contains(&row.entry.name) {
                        self.selection.select_item(i, false);
                    }
                }
            }
        }
    }

    fn update_nav(&self) {
        self.pathbar.back.set_sensitive(!self.back.borrow().is_empty());
        self.pathbar.forward.set_sensitive(!self.fwd.borrow().is_empty());
    }

    /// Hidden files shown or not: refilter.
    pub fn refilter(&self) {
        self.filter.changed(gtk::FilterChange::Different);
    }

    /// The column settings changed.
    pub fn refresh_columns(&self) {
        view::apply_column_settings(&self.view);
    }

    pub fn row_at(&self, pos: u32) -> Option<Row> {
        self.selection
            .item(pos)
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|b| b.borrow::<Row>().clone())
    }

    pub fn selected(&self) -> Vec<Entry> {
        let set = self.selection.selection();
        let mut out = Vec::new();
        if let Some((iter, first)) = gtk::BitsetIter::init_first(&set) {
            if let Some(r) = self.row_at(first) {
                out.push(r.entry);
            }
            for pos in iter {
                if let Some(r) = self.row_at(pos) {
                    out.push(r.entry);
                }
            }
        }
        out
    }

    /// How many items are shown, and the selection's count and size.
    pub fn counts(&self) -> (u32, usize, u64) {
        let sel = self.selected();
        let bytes = sel.iter().filter_map(|e| e.size).sum();
        (self.selection.n_items(), sel.len(), bytes)
    }

    /// Full path of an entry in this pane's folder.
    /// The folder whose rows are on screen.
    pub fn shown_dir(&self) -> String {
        let shown = self.shown_dir.borrow().clone();
        if shown.is_empty() {
            self.cwd()
        } else {
            shown
        }
    }

    pub fn path_of(&self, name: &str) -> String {
        let cwd = self.shown_dir();
        if self.is_local() {
            std::path::Path::new(&cwd).join(name).to_string_lossy().into_owned()
        } else {
            path::join(&cwd, name)
        }
    }

    fn activate(self: &Rc<Self>, pos: u32) {
        let Some(row) = self.row_at(pos) else { return };
        if row.entry.is_dir {
            let p = self.path_of(&row.entry.name);
            self.go(&p);
            return;
        }
        if let Some(win) = self.win.borrow().upgrade() {
            win.activate_file(self.side, row.entry);
        }
    }

    fn notify_status(&self) {
        if let Some(win) = self.win.borrow().upgrade() {
            win.update_status();
        }
    }

    /// Move the selection `step` rows from the first selected one, past
    /// folders when `files_only`, and return what it lands on.
    pub fn select_neighbor(&self, step: i64, files_only: bool) -> Option<Entry> {
        let set = self.selection.selection();
        let (_, first) = gtk::BitsetIter::init_first(&set)?;
        let n = i64::from(self.selection.n_items());
        let mut pos = i64::from(first) + step;
        while (0..n).contains(&pos) {
            let row = self.row_at(pos as u32)?;
            if !(files_only && row.entry.is_dir) {
                self.selection.select_item(pos as u32, true);
                self.view.scroll_to(pos as u32, None, gtk::ListScrollFlags::FOCUS, None);
                return Some(row.entry);
            }
            pos += step;
        }
        None
    }

    /// Select the entry named `name` and scroll to it.
    pub fn reveal(&self, name: &str) {
        for i in 0..self.selection.n_items() {
            if self.row_at(i).is_some_and(|r| r.entry.name == name) {
                self.selection.select_item(i, true);
                self.view.scroll_to(i, None, gtk::ListScrollFlags::FOCUS, None);
                return;
            }
        }
    }
}

/// List a folder of whatever the pane shows, off the main thread.
pub async fn list_source(source: &Source, path: &str) -> Result<Vec<Entry>> {
    let p = path.to_string();
    match source {
        Source::None => Ok(Vec::new()),
        Source::Local => runtime::run(async move { LocalBackend.list(&p).await }).await,
        Source::Remote { session, .. } => {
            let s = session.clone();
            runtime::run(async move { s.list(&p).await }).await
        }
    }
}
