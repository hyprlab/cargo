//! Settings, laid out as Hylki's: one window, a sidebar of categories in
//! sections with a search over every row, and the chosen category's groups
//! on the right. A page is built the first time it is shown. Narrow, the
//! split folds into one pane with the categories first.

mod pages;
mod sites;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;

use crate::i18n::{i18n, i18n_noop};
use crate::ui::window::Win;

pub struct SidePage {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
}

/// The sidebar, section by section.
pub const SIDE_PAGES: &[(&str, &[SidePage])] = &[
    (
        i18n_noop("Sites"),
        &[
            SidePage { id: "sites", title: i18n_noop("Sites"), icon: "network-server-symbolic" },
            SidePage { id: "trust", title: i18n_noop("Trusted Keys"), icon: "channel-secure-symbolic" },
        ],
    ),
    (
        i18n_noop("Settings"),
        &[
            SidePage { id: "general", title: i18n_noop("General"), icon: "preferences-system-symbolic" },
            SidePage { id: "appearance", title: i18n_noop("Appearance"), icon: "preferences-desktop-appearance-symbolic" },
            SidePage { id: "browser", title: i18n_noop("File Browser"), icon: "folder-symbolic" },
            SidePage { id: "transfers", title: i18n_noop("Transfers"), icon: "network-transmit-receive-symbolic" },
            SidePage { id: "editing", title: i18n_noop("Editing"), icon: "document-edit-symbolic" },
            SidePage { id: "connections", title: i18n_noop("Connections"), icon: "network-wired-symbolic" },
            SidePage { id: "console", title: i18n_noop("Console"), icon: "utilities-terminal-symbolic" },
        ],
    ),
];

fn side_page(id: &str) -> Option<&'static SidePage> {
    SIDE_PAGES.iter().flat_map(|(_, p)| p.iter()).find(|p| p.id == id)
}

pub struct Prefs {
    pub window: adw::Window,
    split: adw::NavigationSplitView,
    content: adw::NavigationPage,
    stack: gtk::Stack,
    side_list: gtk::ListBox,
    side_stack: gtk::Stack,
    results: gtk::ListBox,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    built: RefCell<HashMap<&'static str, gtk::Widget>>,
    pub win: Weak<Win>,
    sites: RefCell<Option<Rc<sites::SitesPage>>>,
}

/// Apply the Style setting, at startup.
pub fn apply_color_scheme_now() {
    pages::apply_color_scheme();
}

thread_local! {
    static PREFS: RefCell<Option<Rc<Prefs>>> = const { RefCell::new(None) };
}

/// The Settings window, once it has been opened.
pub fn window() -> Option<adw::Window> {
    PREFS.with(|p| p.borrow().as_ref().map(|p| p.window.clone()))
}

/// Show Settings, on `page` when given.
pub fn open(win: &Rc<Win>, page: Option<&str>) {
    let prefs = PREFS.with(|p| p.borrow().clone()).unwrap_or_else(|| {
        let p = Prefs::new(win);
        PREFS.with(|slot| *slot.borrow_mut() = Some(p.clone()));
        p
    });
    let first = page
        .map(str::to_string)
        .or_else(|| prefs.shown())
        .unwrap_or_else(|| "sites".to_string());
    prefs.select(&first);
    prefs.window.present();
}

impl Prefs {
    fn new(win: &Rc<Win>) -> Rc<Prefs> {
        let window = adw::Window::new();
        window.set_title(Some(&i18n("Settings")));
        window.set_default_size(920, 848);
        window.set_modal(false);
        window.set_hide_on_close(true);
        window.set_transient_for(Some(&win.window));
        window.add_css_class("settings-window");

        let side_header = adw::HeaderBar::new();
        side_header.set_show_end_title_buttons(false);
        let search_btn = gtk::ToggleButton::new();
        search_btn.set_icon_name("system-search-symbolic");
        search_btn.set_tooltip_text(Some(&i18n("Search Settings")));
        side_header.pack_start(&search_btn);
        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some(&i18n("Search settings")));
        search_entry.set_hexpand(true);
        let search_bar = gtk::SearchBar::new();
        search_bar.set_child(Some(&search_entry));
        search_bar.connect_entry(&search_entry);
        search_bar.set_key_capture_widget(Some(&window));
        search_btn
            .bind_property("active", &search_bar, "search-mode-enabled")
            .bidirectional()
            .sync_create()
            .build();

        let side_list = gtk::ListBox::new();
        side_list.add_css_class("navigation-sidebar");
        side_list.add_css_class("settings-side");
        let results = gtk::ListBox::new();
        results.add_css_class("navigation-sidebar");
        let no_results = adw::StatusPage::new();
        no_results.set_icon_name(Some("system-search-symbolic"));
        no_results.set_title(&i18n("No Results"));
        no_results.add_css_class("compact");
        let side_stack = gtk::Stack::new();
        let scroll = |w: &gtk::Widget| {
            let s = gtk::ScrolledWindow::new();
            s.set_hscrollbar_policy(gtk::PolicyType::Never);
            s.set_child(Some(w));
            s.set_vexpand(true);
            s
        };
        side_stack.add_named(&scroll(side_list.upcast_ref()), Some("pages"));
        side_stack.add_named(&scroll(results.upcast_ref()), Some("results"));
        side_stack.add_named(&no_results, Some("empty"));
        let side_view = adw::ToolbarView::new();
        side_view.add_top_bar(&side_header);
        side_view.add_top_bar(&search_bar);
        side_view.set_content(Some(&side_stack));
        let sidebar = adw::NavigationPage::new(&side_view, &i18n("Settings"));

        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        let content = adw::NavigationPage::new(&stack, &i18n("Sites"));
        let split = adw::NavigationSplitView::new();
        split.set_min_sidebar_width(180.0);
        split.set_max_sidebar_width(250.0);
        split.set_sidebar_width_fraction(0.27);
        split.set_sidebar(Some(&sidebar));
        split.set_content(Some(&content));
        window.set_content(Some(&split));

        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            640.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        narrow.add_setter(&side_header, "show-end-title-buttons", Some(&true.to_value()));
        window.add_breakpoint(narrow);
        let esc = gtk::ShortcutController::new();
        esc.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::CallbackAction::new(|w, _| {
                if let Some(w) = w.downcast_ref::<adw::Window>() {
                    w.close();
                }
                glib::Propagation::Stop
            })),
        ));
        window.add_controller(esc);

        let prefs = Rc::new(Prefs {
            window,
            split,
            content,
            stack,
            side_list,
            side_stack,
            results,
            search_bar,
            search_entry,
            built: RefCell::new(HashMap::new()),
            win: Rc::downgrade(win),
            sites: RefCell::new(None),
        });
        prefs.fill_sidebar();
        prefs.wire_search();
        prefs
    }

    fn fill_sidebar(self: &Rc<Self>) {
        for (section, pages) in SIDE_PAGES {
            let heading = gtk::ListBoxRow::new();
            heading.set_selectable(false);
            heading.set_activatable(false);
            heading.add_css_class("settings-side-heading");
            let label = gtk::Label::new(Some(&i18n(section)));
            label.set_xalign(0.0);
            label.add_css_class("caption-heading");
            label.add_css_class("dim-label");
            heading.set_child(Some(&label));
            self.side_list.append(&heading);
            for page in pages.iter() {
                let row = gtk::ListBoxRow::new();
                row.set_widget_name(&format!("page:{}", page.id));
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                line.append(&gtk::Image::from_icon_name(page.icon));
                let label = gtk::Label::new(Some(&i18n(page.title)));
                label.set_xalign(0.0);
                line.append(&label);
                row.set_child(Some(&line));
                self.side_list.append(&row);
            }
        }
        let me = Rc::downgrade(self);
        self.side_list.connect_row_selected(move |_, row| {
            let (Some(me), Some(row)) = (me.upgrade(), row) else { return };
            if let Some(id) = row.widget_name().strip_prefix("page:") {
                me.show(id);
                me.split.set_show_content(true);
            }
        });
    }

    fn shown(&self) -> Option<String> {
        self.stack.visible_child_name().map(|s| s.to_string())
    }

    /// Select a category; the selection handler shows it.
    pub fn select(self: &Rc<Self>, id: &str) {
        let name = format!("page:{id}");
        let mut i = 0;
        while let Some(row) = self.side_list.row_at_index(i) {
            if row.widget_name() == name {
                self.side_list.select_row(Some(&row));
                break;
            }
            i += 1;
        }
        self.show(id);
    }

    /// Build the page the first time, then show it alone.
    fn show(self: &Rc<Self>, id: &str) {
        let Some(page) = side_page(id) else { return };
        self.ensure(page);
        self.stack.set_visible_child_name(page.id);
        // Pages not on screen are hidden, so a restyle skips their rows.
        let mut child = self.stack.first_child();
        while let Some(c) = child {
            c.set_visible(self.stack.page(&c).name().as_deref() == Some(page.id));
            child = c.next_sibling();
        }
        self.content.set_title(&i18n(page.title));
    }

    fn ensure(self: &Rc<Self>, page: &'static SidePage) -> gtk::Widget {
        if let Some(w) = self.built.borrow().get(page.id) {
            return w.clone();
        }
        let body: gtk::Widget = match page.id {
            "sites" => {
                let s = sites::SitesPage::new(self);
                let w = s.root.clone().upcast();
                *self.sites.borrow_mut() = Some(s);
                w
            }
            "trust" => sites::trust_page().upcast(),
            id => pages::build(id, self).upcast(),
        };
        // Every page but Sites (which has headers of its own) gets one here.
        let widget: gtk::Widget = if page.id == "sites" {
            body
        } else {
            let header = adw::HeaderBar::new();
            header.set_show_start_title_buttons(false);
            header.set_title_widget(Some(&adw::WindowTitle::new(&i18n(page.title), "")));
            let view = adw::ToolbarView::new();
            view.add_top_bar(&header);
            view.set_content(Some(&body));
            view.upcast()
        };
        self.stack.add_named(&widget, Some(page.id));
        self.built.borrow_mut().insert(page.id, widget.clone());
        widget
    }

    fn wire_search(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        self.search_entry.connect_search_changed(move |e| {
            if let Some(me) = me.upgrade() {
                me.search(&e.text());
            }
        });
        let me = Rc::downgrade(self);
        self.search_bar.connect_search_mode_enabled_notify(move |b| {
            if let Some(me) = me.upgrade() {
                if !b.is_search_mode() {
                    me.side_stack.set_visible_child_name("pages");
                }
            }
        });
        let me = Rc::downgrade(self);
        self.results.connect_row_activated(move |_, row| {
            let Some(me) = me.upgrade() else { return };
            let name = row.widget_name().to_string();
            let Some((page, title)) = name.split_once('\u{1f}') else { return };
            me.search_bar.set_search_mode(false);
            me.select(page);
            me.split.set_show_content(true);
            let built = me.built.borrow().get(page).cloned();
            if let Some(w) = built {
                if let Some(target) = find_row(&w, title) {
                    target.grab_focus();
                    target.add_css_class("settings-search-hit");
                    glib::timeout_add_local_once(std::time::Duration::from_millis(1600), move || {
                        target.remove_css_class("settings-search-hit");
                    });
                }
            }
        });
    }

    /// List every row whose title or subtitle holds the text.
    fn search(self: &Rc<Self>, text: &str) {
        let needle = text.trim().to_lowercase();
        if needle.is_empty() {
            self.side_stack.set_visible_child_name("pages");
            return;
        }
        while let Some(c) = self.results.first_child() {
            self.results.remove(&c);
        }
        let mut n = 0;
        for (_, pages) in SIDE_PAGES {
            for page in pages.iter() {
                let w = self.ensure(page);
                for (title, subtitle) in rows_of(&w) {
                    let hay = format!("{} {}", title.to_lowercase(), subtitle.to_lowercase());
                    if !hay.contains(&needle) {
                        continue;
                    }
                    let row = gtk::ListBoxRow::new();
                    row.set_widget_name(&format!("{}\u{1f}{}", page.id, title));
                    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
                    let t = gtk::Label::new(Some(&title));
                    t.set_xalign(0.0);
                    t.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    let p = gtk::Label::new(Some(&i18n(page.title)));
                    p.set_xalign(0.0);
                    p.add_css_class("caption");
                    p.add_css_class("dim-label");
                    b.append(&t);
                    b.append(&p);
                    row.set_child(Some(&b));
                    self.results.append(&row);
                    n += 1;
                }
            }
        }
        // The visible page again: building them all for the index showed
        // nothing new, but the stack's own visibility pass needs repeating.
        if let Some(cur) = self.shown() {
            self.show(&cur);
        }
        self.side_stack.set_visible_child_name(if n == 0 { "empty" } else { "results" });
    }

    /// The sites changed elsewhere (the rail): the Sites page follows.
    pub fn refresh_sites(&self) {
        if let Some(s) = self.sites.borrow().as_ref() {
            s.refresh();
        }
    }
}

/// Every preference row's title and subtitle under `w`.
fn rows_of(w: &gtk::Widget) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![w.clone()];
    while let Some(w) = stack.pop() {
        if let Some(r) = w.downcast_ref::<adw::PreferencesRow>() {
            let title = r.title().to_string();
            let subtitle = w
                .downcast_ref::<adw::ActionRow>()
                .and_then(|a| a.subtitle())
                .map(|s| s.to_string())
                .unwrap_or_default();
            if !title.is_empty() && r.is_visible() {
                out.push((title, subtitle));
            }
            continue;
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            stack.push(ch.clone());
            c = ch.next_sibling();
        }
    }
    out.reverse();
    out
}

fn find_row(w: &gtk::Widget, title: &str) -> Option<gtk::Widget> {
    let mut stack = vec![w.clone()];
    while let Some(w) = stack.pop() {
        if let Some(r) = w.downcast_ref::<adw::PreferencesRow>() {
            if r.title() == title {
                return Some(w);
            }
            continue;
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            stack.push(ch.clone());
            c = ch.next_sibling();
        }
    }
    None
}
