//! The drawer under the panes: the transfer queue and the console, one at
//! a time, opened from the rail's foot or the status bar.

mod console;
mod transfers;

use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::i18n;

pub use console::ConsoleView;
pub use transfers::Transfers;

pub struct Drawer {
    pub root: gtk::Box,
    pub stack: gtk::Stack,
    pub toggle: adw::ToggleGroup,
    pub transfers: Rc<Transfers>,
    pub console: Rc<ConsoleView>,
    pub close: gtk::Button,
}

impl Default for Drawer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drawer {
    pub fn new() -> Drawer {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("drawer");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.add_css_class("drawer-header");
        let toggle = adw::ToggleGroup::new();
        toggle.add_css_class("flat");
        toggle.add_css_class("round");
        for (name, label) in [("transfers", i18n("Transfers")), ("console", i18n("Console"))] {
            let t = adw::Toggle::new();
            t.set_name(Some(name));
            t.set_label(Some(&label));
            toggle.add(t);
        }
        header.append(&toggle);
        let transfers = Transfers::new();
        let console = ConsoleView::new();
        let tools = gtk::Stack::new();
        tools.set_hexpand(true);
        tools.set_halign(gtk::Align::End);
        tools.set_hhomogeneous(false);
        tools.add_named(&transfers.tools, Some("transfers"));
        tools.add_named(&console.tools, Some("console"));
        header.append(&tools);
        let close = crate::ui::icon_button("window-close-symbolic", &i18n("Close"));
        close.add_css_class("circular");
        header.append(&close);
        root.append(&header);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.add_named(&transfers.root, Some("transfers"));
        stack.add_named(&console.root, Some("console"));
        stack.set_vexpand(true);
        root.append(&stack);
        let (s, t) = (stack.clone(), tools.clone());
        toggle.connect_active_name_notify(move |g| {
            if let Some(name) = g.active_name() {
                s.set_visible_child_name(&name);
                t.set_visible_child_name(&name);
            }
        });
        Drawer {
            root,
            stack,
            toggle,
            transfers,
            console,
            close,
        }
    }

    pub fn show_page(&self, name: &str) {
        self.toggle.set_active_name(Some(name));
        self.stack.set_visible_child_name(name);
    }

    /// Narrow: the page switch shows icons in place of its labels.
    pub fn set_compact(&self, compact: bool) {
        let icons = [("transfers", "network-transmit-receive-symbolic"), ("console", "utilities-terminal-symbolic")];
        for (name, icon) in icons {
            if let Some(t) = self.toggle.toggle_by_name(name) {
                if compact {
                    t.set_tooltip(&if name == "transfers" { i18n("Transfers") } else { i18n("Console") });
                    t.set_label(None);
                    t.set_icon_name(Some(icon));
                } else {
                    t.set_icon_name(None);
                    t.set_label(Some(&if name == "transfers" { i18n("Transfers") } else { i18n("Console") }));
                }
            }
        }
    }

    pub fn page(&self) -> String {
        self.stack
            .visible_child_name()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "transfers".into())
    }
}
