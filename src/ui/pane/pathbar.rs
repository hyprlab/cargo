//! The bar over a pane: back, forward, the folder as a row of crumbs (or a
//! location entry, Ctrl+L), reload and the pane's menu.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::i18n;
use crate::ui::icon_button;

pub struct PathBar {
    pub root: gtk::Box,
    pub back: gtk::Button,
    pub forward: gtk::Button,
    pub refresh: gtk::Button,
    pub menu: gtk::MenuButton,
    /// On the left pane: back to this computer while it shows a server,
    /// and back to that server while it shows this computer. The window
    /// sets its icon and tooltip.
    pub switch: gtk::Button,
    /// Disconnects the server the pane shows.
    pub disconnect: gtk::Button,
    stack: gtk::Stack,
    crumbs: gtk::Box,
    scroller: gtk::ScrolledWindow,
    entry: gtk::Entry,
    path: Rc<RefCell<Option<String>>>,
    on_go: Rc<RefCell<Option<Rc<dyn Fn(&str)>>>>,
}

impl PathBar {
    pub fn new() -> PathBar {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        root.add_css_class("pane-header");
        let back = icon_button("go-previous-symbolic", &i18n("Back"));
        let forward = icon_button("go-next-symbolic", &i18n("Forward"));
        back.set_sensitive(false);
        forward.set_sensitive(false);
        let nav = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        nav.add_css_class("linked");
        nav.append(&back);
        nav.append(&forward);
        root.append(&nav);
        let switch = icon_button("computer-symbolic", &i18n("Show This Computer"));
        switch.set_action_name(Some("win.switch-left"));
        switch.set_visible(false);
        root.append(&switch);

        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs.add_css_class("path-crumbs");
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        scroller.set_child(Some(&crumbs));
        scroller.set_hexpand(true);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.add_css_class("path-entry");
        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_hexpand(true);
        stack.add_named(&scroller, Some("crumbs"));
        stack.add_named(&entry, Some("entry"));
        stack.add_css_class("path-stack");
        root.append(&stack);

        // Eject, as Files disconnects a server in its sidebar.
        let disconnect = icon_button("media-eject-symbolic", &i18n("Disconnect"));
        disconnect.set_visible(false);
        root.append(&disconnect);
        let refresh = icon_button("view-refresh-symbolic", &i18n("Reload"));
        root.append(&refresh);
        let menu = gtk::MenuButton::new();
        menu.set_icon_name("view-more-symbolic");
        menu.set_tooltip_text(Some(&i18n("Folder Menu")));
        menu.add_css_class("flat");
        root.append(&menu);

        let bar = PathBar {
            root,
            back,
            forward,
            refresh,
            menu,
            switch,
            disconnect,
            stack,
            crumbs,
            scroller,
            entry,
            path: Rc::new(RefCell::new(None)),
            on_go: Rc::new(RefCell::new(None)),
        };
        bar.wire();
        bar
    }

    fn wire(&self) {
        // Clicking the bar beside the crumbs types a location.
        let click = gtk::GestureClick::new();
        let (stack, entry, path) = (self.stack.clone(), self.entry.clone(), self.path.clone());
        click.connect_released(move |g, _, x, y| {
            let Some(w) = g.widget() else { return };
            if w.pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|p| p.ancestor(gtk::Button::static_type()).is_some())
            {
                return;
            }
            if let Some(p) = path.borrow().as_ref() {
                entry.set_text(p);
                stack.set_visible_child_name("entry");
                entry.grab_focus();
            }
        });
        self.scroller.add_controller(click);
        let (stack, on_go, root) = (self.stack.clone(), self.on_go.clone(), self.root.clone());
        self.entry.connect_activate(move |e| {
            let text = e.text().trim().to_string();
            stack.set_visible_child_name("crumbs");
            if text.is_empty() {
                return;
            }
            // "~/" is this computer's home only in this computer's pane.
            let text = if root.has_css_class("local") { crate::sites::expand_home(&text) } else { text };
            if let Some(cb) = on_go.borrow().clone() {
                cb(&text);
            }
        });
        let key = gtk::EventControllerKey::new();
        let stack = self.stack.clone();
        key.connect_key_pressed(move |_, k, _, _| {
            if k == gtk::gdk::Key::Escape {
                stack.set_visible_child_name("crumbs");
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.entry.add_controller(key);
        let focus = gtk::EventControllerFocus::new();
        let stack = self.stack.clone();
        focus.connect_leave(move |_| stack.set_visible_child_name("crumbs"));
        self.entry.add_controller(focus);
    }

    /// Whether the bar shows this computer's folders: "~" and the Home
    /// crumb mean this computer's home only then.
    pub fn set_local(&self, local: bool) {
        if local {
            self.root.add_css_class("local");
        } else {
            self.root.remove_css_class("local");
        }
    }

    pub fn connect_go(&self, f: impl Fn(&str) + 'static) {
        *self.on_go.borrow_mut() = Some(Rc::new(f));
    }

    pub fn set_enabled(&self, on: bool) {
        self.stack.set_sensitive(on);
        self.refresh.set_sensitive(on);
        if !on {
            self.back.set_sensitive(false);
            self.forward.set_sensitive(false);
        }
    }

    /// Show the location entry, for Ctrl+L.
    pub fn edit(&self) {
        if let Some(p) = self.path.borrow().as_ref() {
            self.entry.set_text(p);
        }
        self.stack.set_visible_child_name("entry");
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    pub fn set_path(&self, path: Option<&str>) {
        *self.path.borrow_mut() = path.map(str::to_string);
        while let Some(c) = self.crumbs.first_child() {
            self.crumbs.remove(&c);
        }
        let Some(path) = path else { return };
        let home = crate::paths::home().to_string_lossy().into_owned();
        let local = path.starts_with('/') && std::path::Path::new(path).is_absolute() && !path.is_empty();
        let mut parts: Vec<(String, String, Option<&str>)> = Vec::new();
        if local && (path == home || path.starts_with(&format!("{home}/"))) && self.is_local_hint(path) {
            parts.push((i18n("Home"), home.clone(), Some("user-home-symbolic")));
            let rest = path[home.len()..].trim_start_matches('/');
            let mut acc = home.clone();
            for seg in rest.split('/').filter(|s| !s.is_empty()) {
                acc = format!("{acc}/{seg}");
                parts.push((seg.to_string(), acc.clone(), None));
            }
        } else {
            for (i, (name, p)) in crate::remote::path::crumbs(path).into_iter().enumerate() {
                if i == 0 {
                    parts.push((String::new(), p, Some("drive-harddisk-symbolic")));
                } else {
                    parts.push((name, p, None));
                }
            }
        }
        let last = parts.len().saturating_sub(1);
        for (i, (name, p, icon)) in parts.into_iter().enumerate() {
            if i > 0 {
                let sep = gtk::Label::new(Some("/"));
                sep.add_css_class("dim-label");
                sep.add_css_class("crumb-sep");
                self.crumbs.append(&sep);
            }
            let b = gtk::Button::new();
            b.add_css_class("flat");
            b.add_css_class("crumb");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            if let Some(icon) = icon {
                content.append(&gtk::Image::from_icon_name(icon));
            }
            if !name.is_empty() {
                // Whole names: a long path scrolls to its end instead of
                // squeezing every crumb to an ellipsis.
                let l = gtk::Label::new(Some(&name));
                content.append(&l);
            }
            b.set_child(Some(&content));
            b.set_tooltip_text(Some(&p));
            if i == last {
                b.add_css_class("current");
            }
            let on_go = self.on_go.clone();
            b.connect_clicked(move |_| {
                if let Some(cb) = on_go.borrow().clone() {
                    cb(&p);
                }
            });
            self.crumbs.append(&b);
        }
        // The current folder at the end in view.
        let sc = self.scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = sc.hadjustment();
            adj.set_value(adj.upper());
        });
    }

    /// A home-relative crumb only makes sense for this computer's paths:
    /// the pane sets this by being the local one, which shows as a path
    /// that exists here.
    fn is_local_hint(&self, path: &str) -> bool {
        std::path::Path::new(path).exists() && self.root.has_css_class("local")
    }
}
