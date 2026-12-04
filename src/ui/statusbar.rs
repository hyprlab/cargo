//! The status bar at the foot of the window: what each pane shows, each
//! under its own pane; what the app is doing now; the transfers running.

use adw::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Busy,
    Error,
}

pub struct StatusBar {
    pub root: gtk::Box,
    local_seg: gtk::Box,
    local: gtk::Label,
    remote: gtk::Label,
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

/// The bar's spacing, and its left padding in styles.css (`.statusbar`).
const SPACING: i32 = 8;

/// A label that takes the width it is given and ellipsizes past it, rather
/// than asking for its whole text.
fn pane_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.set_xalign(0.0);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(1);
    l.set_hexpand(true);
    l.add_css_class("numeric");
    l
}

impl StatusBar {
    pub fn new() -> StatusBar {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, SPACING);
        root.add_css_class("statusbar");
        let local = pane_label();
        let local_seg = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // Its width is set by follow(), not taken from the label inside.
        local_seg.set_hexpand(false);
        local_seg.append(&local);
        let remote = pane_label();
        root.append(&local_seg);
        root.append(&remote);

        let spinner = adw::Spinner::new();
        spinner.set_visible(false);
        let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        icon.add_css_class("error");
        icon.set_visible(false);
        let label = gtk::Label::new(None);
        label.set_xalign(1.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        // Room for a message without crowding out the remote pane's line.
        label.set_max_width_chars(48);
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
            local_seg,
            local,
            remote,
            spinner,
            icon,
            label,
            transfers,
            transfers_label,
        }
    }

    /// Keep the local pane's line as wide as the local pane, so the remote
    /// pane's line starts under the remote pane.
    pub fn follow(&self, panes: &gtk::Paned) {
        let seg = self.local_seg.clone();
        panes.connect_position_notify(move |p| {
            seg.set_size_request((p.position() - SPACING).max(0), -1);
        });
    }

    /// What the panes show: both side by side, or one alone when only one
    /// pane is on screen.
    pub fn set_panes(&self, local: Option<&str>, remote: Option<&str>) {
        let fill = |l: &gtk::Label, text: &str| {
            l.set_text(text);
            l.set_tooltip_text((!text.is_empty()).then_some(text));
        };
        match (local, remote) {
            (Some(a), Some(b)) => {
                self.local_seg.set_visible(true);
                fill(&self.local, a);
                fill(&self.remote, b);
            }
            (one, other) => {
                self.local_seg.set_visible(false);
                fill(&self.remote, one.or(other).unwrap_or_default());
            }
        }
    }

    /// What the app is doing now; empty when it is idle.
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
