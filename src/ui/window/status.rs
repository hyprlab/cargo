//! The status bar's words: where each pane's files are and how many, and
//! what the app is doing.

use gtk::prelude::*;

use super::Win;
use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::session::SessionState;
use crate::sites::Site;
use crate::ui::pane::Side;
use crate::ui::statusbar::Tone;

/// A server as the status bar names it: its name, and its address when the
/// name is not the address already.
fn server_place(site: &Site) -> String {
    let name = site.display_name();
    if site.host.is_empty() || name == site.host {
        name
    } else {
        format!("{name} ({})", site.host)
    }
}

impl Win {
    /// Where a pane's files are: this computer, a server, or nowhere yet.
    fn pane_place(&self, side: Side) -> Option<String> {
        if self.pane(side).is_local() {
            return Some(i18n("This Computer"));
        }
        let site = self.site_on(side).and_then(|id| self.site(&id))?;
        Some(server_place(&site))
    }

    /// A pane's line in the status bar: where, and what it holds.
    fn pane_summary(&self, side: Side) -> String {
        let pane = self.pane(side);
        let Some(place) = self.pane_place(side) else {
            return i18n("Not connected");
        };
        if !pane.is_connected() {
            // Connecting, or failed: the place alone, the rest says why.
            return place;
        }
        let (shown, selected, bytes) = pane.counts();
        let mut count = ni18n_f("{n} item", "{n} items", shown, &[("n", &shown.to_string())]);
        if selected > 0 {
            count.push_str(", ");
            count.push_str(&ni18n_f(
                "{n} selected",
                "{n} selected",
                selected as u32,
                &[("n", &selected.to_string())],
            ));
            if bytes > 0 {
                count.push_str(&format!(" ({})", crate::ui::format_size(bytes)));
            }
        }
        i18n_f("{place}: {count}", &[("place", &place), ("count", &count)])
    }

    /// Say what each pane holds, and what the app is doing.
    pub fn update_status(&self) {
        let local = self.pane_summary(Side::Local);
        let remote = self.pane_summary(Side::Remote);
        if self.narrow.get() {
            let shown = if self.remote.root.is_visible() { remote } else { local };
            self.status.set_panes(Some(&shown), None);
        } else {
            self.status.set_panes(Some(&local), Some(&remote));
        }
        if let Some(b) = self.busy.borrow().clone() {
            self.status.set(&b, Tone::Busy);
            return;
        }
        for side in [Side::Remote, Side::Local] {
            let Some(site) = self.site_on(side).and_then(|id| self.site(&id)) else { continue };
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
        self.status.set("", Tone::Plain);
    }
}
