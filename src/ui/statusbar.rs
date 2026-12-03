//! The status bar at the foot of the window: what the app is doing now on
//! the left, the transfers running on the right.

use adw::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Busy,
    Error,
}

pub struct StatusBar {
    pub root: gtk::Box,
    spinner: adw::Spinner,
    icon: gtk::Image,
    label: gtk::Label,
    pub transfers: gtk::Button,
    transfers_label: gtk::Label,
}

impl Default for StatusBar {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusBar {
    pub fn new() -> StatusBar {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("statusbar");
        let spinner = adw::Spinner::new();
        spinner.set_visible(false);
        let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        icon.add_css_class("error");
        icon.set_visible(false);
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("numeric");
        root.append(&spinner);
        root.append(&icon);
        root.append(&label);
        let transfers_label = gtk::Label::new(None);
        transfers_label.add_css_class("numeric");
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let arrows = gtk::Image::from_icon_name("network-transmit-receive-symbolic");
        inner.append(&arrows);
        inner.append(&transfers_label);
        let transfers = gtk::Button::new();
        transfers.set_child(Some(&inner));
        transfers.add_css_class("flat");
        transfers.set_visible(false);
        transfers.set_tooltip_text(Some(&crate::i18n::i18n("Show Transfers")));
        transfers.set_action_name(Some("win.show-transfers"));
        root.append(&transfers);
        StatusBar {
            root,
            spinner,
            icon,
            label,
            transfers,
            transfers_label,
        }
    }

    pub fn set(&self, text: &str, tone: Tone) {
        self.label.set_text(text);
        self.label.set_tooltip_text((!text.is_empty()).then_some(text));
        self.spinner.set_visible(tone == Tone::Busy);
        self.icon.set_visible(tone == Tone::Error);
        if tone == Tone::Error {
            self.label.add_css_class("error");
        } else {
            self.label.remove_css_class("error");
        }
    }

    pub fn set_transfers(&self, summary: Option<String>) {
        match summary {
            Some(s) => {
                self.transfers_label.set_text(&s);
                self.transfers.set_visible(true);
            }
            None => self.transfers.set_visible(false),
        }
    }
}
