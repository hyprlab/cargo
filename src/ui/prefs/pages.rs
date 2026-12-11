//! The settings categories: each a page of groups whose rows write
//! straight to the settings file and take effect at once.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use super::Prefs;
use crate::config::{ColorScheme, ConflictPolicy, DateStyle, DoubleClick, Settings};
use crate::i18n::i18n;
use crate::ui::window::Win;

type Get<T> = fn(&Settings) -> T;
type Set<T> = fn(&mut Settings, T);
type After = fn(&Rc<Win>);

struct Page {
    page: adw::PreferencesPage,
    win: std::rc::Weak<Win>,
}

impl Page {
    fn group(&self, title: &str, description: &str) -> adw::PreferencesGroup {
        let g = adw::PreferencesGroup::new();
        if !title.is_empty() {
            g.set_title(title);
        }
        if !description.is_empty() {
            g.set_description(Some(description));
        }
        self.page.add(&g);
        g
    }

    fn switch(&self, g: &adw::PreferencesGroup, title: &str, subtitle: &str, get: Get<bool>, set: Set<bool>, after: Option<After>) {
        let row = crate::ui::switch_row(title, subtitle, get(&crate::config::get()));
        let win = self.win.clone();
        row.connect_active_notify(move |r| {
            let on = r.is_active();
            crate::config::update(|s| set(s, on));
            if let (Some(f), Some(w)) = (after, win.upgrade()) {
                f(&w);
            }
        });
        g.add(&row);
    }

    fn combo<T: Copy + PartialEq + 'static>(
        &self,
        g: &adw::PreferencesGroup,
        title: &str,
        subtitle: &str,
        options: &[(T, String)],
        get: Get<T>,
        set: Set<T>,
        after: Option<After>,
    ) {
        let labels: Vec<String> = options.iter().map(|(_, l)| l.clone()).collect();
        let current = get(&crate::config::get());
        let pos = options.iter().position(|(v, _)| *v == current).unwrap_or(0) as u32;
        let row = crate::ui::combo_row(title, subtitle, &labels, pos);
        let values: Vec<T> = options.iter().map(|(v, _)| *v).collect();
        let win = self.win.clone();
        row.connect_selected_notify(move |r| {
            if let Some(v) = values.get(r.selected() as usize).copied() {
                crate::config::update(|s| set(s, v));
                if let (Some(f), Some(w)) = (after, win.upgrade()) {
                    f(&w);
                }
            }
        });
        g.add(&row);
    }

    fn spin(&self, g: &adw::PreferencesGroup, title: &str, subtitle: &str, range: (f64, f64), get: Get<f64>, set: Set<f64>) {
        let row = adw::SpinRow::with_range(range.0, range.1, 1.0);
        row.set_title(title);
        if !subtitle.is_empty() {
            row.set_subtitle(subtitle);
        }
        row.set_value(get(&crate::config::get()));
        row.connect_value_notify(move |r| {
            let v = r.value();
            crate::config::update(|s| set(s, v));
        });
        g.add(&row);
    }

    fn text(&self, g: &adw::PreferencesGroup, title: &str, get: Get<String>, set: Set<String>) {
        let row = crate::ui::entry_row(title, &get(&crate::config::get()));
        row.set_show_apply_button(true);
        row.connect_apply(move |r| {
            let t = r.text().to_string();
            crate::config::update(|s| set(s, t));
        });
        g.add(&row);
    }
}

fn reload_panes(w: &Rc<Win>) {
    w.local.reload();
    w.remote.reload();
}

fn columns(w: &Rc<Win>) {
    w.local.refresh_columns();
    w.remote.refresh_columns();
}

pub fn apply_color_scheme() {
    let scheme = match crate::config::get().color_scheme {
        ColorScheme::System => adw::ColorScheme::Default,
        ColorScheme::Light => adw::ColorScheme::ForceLight,
        ColorScheme::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

fn sync_action(w: &Rc<Win>, name: &str, on: bool) {
    if let Some(a) = w.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
        a.set_state(&on.to_variant());
    }
}

pub fn build(id: &str, prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let p = Page { page: adw::PreferencesPage::new(), win: prefs.win.clone() };
    match id {
        "general" => {
            let g = p.group(&i18n("Starting"), "");
            p.switch(&g, &i18n("Reconnect to the Last Site"), "", |s| s.reconnect_last_site, |s, v| s.reconnect_last_site = v, None);
            let g = p.group(&i18n("Files on the Server"), "");
            p.combo(
                &g,
                &i18n("Double-Click a File"),
                "",
                &[
                    (DoubleClick::Download, i18n("Download")),
                    (DoubleClick::Edit, i18n("Open in Editor")),
                    (DoubleClick::Nothing, i18n("Do Nothing")),
                ],
                |s| s.remote_double_click,
                |s, v| s.remote_double_click = v,
                None,
            );
            p.switch(
                &g,
                &i18n("Ask Before Deleting"),
                &i18n("Files deleted on a server cannot be recovered."),
                |s| s.confirm_delete,
                |s, v| s.confirm_delete = v,
                None,
            );
            let g = p.group(&i18n("Notifications"), "");
            p.switch(
                &g,
                &i18n("Notify When Transfers Finish"),
                &i18n("Only while the window is in the background."),
                |s| s.notify_when_done,
                |s, v| s.notify_when_done = v,
                None,
            );
            // Only where the app can look: a build from source cannot.
            if crate::updates::Install::detect().is_some() {
                let g = p.group(&i18n("Updates"), "");
                p.switch(
                    &g,
                    &i18n("Check for Updates"),
                    &i18n("Asks the server this copy was installed from, once a day."),
                    |s| s.check_updates,
                    |s, v| s.check_updates = v,
                    Some(|w| w.refresh_updates()),
                );
            }
        }
        "appearance" => {
            let g = p.group("", "");
            p.combo(
                &g,
                &i18n("Style"),
                "",
                &[
                    (ColorScheme::System, i18n("Follow System")),
                    (ColorScheme::Light, i18n("Light")),
                    (ColorScheme::Dark, i18n("Dark")),
                ],
                |s| s.color_scheme,
                |s, v| s.color_scheme = v,
                Some(|_| apply_color_scheme()),
            );
            p.switch(&g, &i18n("Show the Status Bar"), "", |s| s.show_status_bar, |s, v| s.show_status_bar = v, Some(|w| {
                let on = crate::config::get().show_status_bar;
                w.main_view.set_reveal_bottom_bars(on);
                sync_action(w, "show-status-bar", on);
            }));
            p.switch(
                &g,
                &i18n("Show Connection Dots in the Rail"),
                &i18n("Green while connected, amber while connecting, red after a failure."),
                |s| s.rail_status_dots,
                |s, v| s.rail_status_dots = v,
                Some(|w| w.rebuild_rail()),
            );
        }
        "browser" => {
            let g = p.group(&i18n("Lists"), "");
            p.switch(&g, &i18n("Show Hidden Files"), "", |s| s.show_hidden, |s, v| s.show_hidden = v, Some(|w| {
                let on = crate::config::get().show_hidden;
                sync_action(w, "show-hidden", on);
                w.local.refilter();
                w.remote.refilter();
            }));
            p.switch(&g, &i18n("Folders Before Files"), "", |s| s.folders_first, |s, v| s.folders_first = v, Some(|_| {
                crate::ui::pane::folders_first_changed();
            }));
            p.combo(
                &g,
                &i18n("Dates"),
                "",
                &[(DateStyle::Relative, i18n("Today, Yesterday, then the Date")), (DateStyle::Full, i18n("Date and Time"))],
                |s| s.date_style,
                |s, v| s.date_style = v,
                Some(reload_panes),
            );
            let g = p.group(&i18n("Columns"), "");
            p.switch(&g, &i18n("Kind"), "", |s| s.show_kind, |s, v| s.show_kind = v, Some(columns));
            p.switch(&g, &i18n("Permissions"), "", |s| s.show_permissions, |s, v| s.show_permissions = v, Some(columns));
        }
        "transfers" => {
            let g = p.group("", "");
            p.spin(
                &g,
                &i18n("Simultaneous Transfers"),
                &i18n("Each uses a connection of its own."),
                (1.0, 10.0),
                |s| f64::from(s.concurrent_transfers),
                |s, v| s.concurrent_transfers = v as u32,
            );
            p.combo(
                &g,
                &i18n("When a File Exists"),
                "",
                &[
                    (ConflictPolicy::Ask, i18n("Ask")),
                    (ConflictPolicy::Overwrite, i18n("Replace")),
                    (ConflictPolicy::OverwriteIfNewer, i18n("Replace if Newer")),
                    (ConflictPolicy::OverwriteIfDifferent, i18n("Replace if Different")),
                    (ConflictPolicy::Resume, i18n("Resume")),
                    (ConflictPolicy::Rename, i18n("Keep Both")),
                    (ConflictPolicy::Skip, i18n("Skip")),
                ],
                |s| s.conflict_policy,
                |s, v| s.conflict_policy = v,
                None,
            );
            p.switch(
                &g,
                &i18n("Keep Modification Dates"),
                &i18n("The copy gets the original's date, where the server allows."),
                |s| s.preserve_mtime,
                |s, v| s.preserve_mtime = v,
                None,
            );
            p.switch(&g, &i18n("Remove Finished Transfers"), "", |s| s.clear_finished, |s, v| s.clear_finished = v, None);
            let g = p.group(&i18n("Skipped Files"), &i18n("Names or patterns such as *.tmp, separated by commas."));
            p.text(&g, &i18n("Skip"), |s| s.skip_patterns.clone(), |s, v| s.skip_patterns = v);
        }
        "editing" => {
            let g = p.group(&i18n("Editor"), &i18n("Empty uses the default application for each file type."));
            p.text(&g, &i18n("Command"), |s| s.editor_command.clone(), |s, v| s.editor_command = v);
            let g = p.group("", "");
            p.switch(
                &g,
                &i18n("Send Saved Changes to the Server"),
                "",
                |s| s.upload_on_save,
                |s, v| s.upload_on_save = v,
                None,
            );
        }
        "connections" => {
            let g = p.group("", "");
            p.spin(
                &g,
                &i18n("Timeout"),
                &i18n("Seconds to wait for a server before giving up."),
                (5.0, 600.0),
                |s| s.timeout_secs as f64,
                |s, v| s.timeout_secs = v as u64,
            );
            p.spin(
                &g,
                &i18n("Keep-Alive Interval"),
                &i18n("Seconds between messages on an idle connection. 0 turns them off."),
                (0.0, 900.0),
                |s| s.keepalive_secs as f64,
                |s, v| s.keepalive_secs = v as u64,
            );
            p.switch(
                &g,
                &i18n("Reconnect When the Connection Drops"),
                "",
                |s| s.reconnect,
                |s, v| s.reconnect = v,
                None,
            );
        }
        "console" => {
            let g = p.group("", "");
            p.switch(&g, &i18n("Show Times"), "", |s| s.console_timestamps, |s, v| s.console_timestamps = v, None);
            p.spin(
                &g,
                &i18n("Lines Kept"),
                &i18n("Older lines are dropped."),
                (500.0, 100000.0),
                |s| f64::from(s.console_max_lines),
                |s, v| s.console_max_lines = v as u32,
            );
        }
        _ => {}
    }
    p.page
}
