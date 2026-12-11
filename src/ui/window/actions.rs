//! The window's actions and their keyboard shortcuts.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Win;
use crate::i18n::i18n;
use crate::ui::pane::Side;

fn add(win: &Rc<Win>, name: &str, f: impl Fn(&Rc<Win>) + 'static) -> gio::SimpleAction {
    let a = gio::SimpleAction::new(name, None);
    let me = Rc::downgrade(win);
    a.connect_activate(move |_, _| {
        if let Some(me) = me.upgrade() {
            f(&me);
        }
    });
    win.window.add_action(&a);
    a
}

pub fn install(win: &Rc<Win>) {
    add(win, "quick-connect", crate::ui::quick_connect::open);
    add(win, "add-site", |w| w.add_site_dialog());
    add(win, "reconnect", |w| {
        // The pane in focus when it shows a server, else the right one.
        let side = if w.site_on(w.active.get()).is_some() { w.active.get() } else { Side::Remote };
        w.reconnect(side);
    });
    let a = gio::SimpleAction::new("reconnect-side", Some(glib::VariantTy::STRING));
    let me = Rc::downgrade(win);
    a.connect_activate(move |_, v| {
        let side = match v.and_then(|v| v.get::<String>()).as_deref() {
            Some("local") => Side::Local,
            _ => Side::Remote,
        };
        if let Some(me) = me.upgrade() {
            me.reconnect(side);
        }
    });
    win.window.add_action(&a);
    add(win, "show-local", |w| w.show_local());
    add(win, "switch-left", |w| w.switch_left());
    let a = gio::SimpleAction::new("disconnect-side", Some(glib::VariantTy::STRING));
    let me = Rc::downgrade(win);
    a.connect_activate(move |_, v| {
        let side = match v.and_then(|v| v.get::<String>()).as_deref() {
            Some("local") => Side::Local,
            _ => Side::Remote,
        };
        if let Some(me) = me.upgrade() {
            if let Some(id) = me.site_on(side) {
                me.disconnect(&id);
            }
        }
    });
    win.window.add_action(&a);
    add(win, "disconnect", |w| {
        if let Some(s) = w.focus_site() {
            w.disconnect(&s.id);
        }
    });
    add(win, "synchronize", crate::ui::sync_dialog::open);
    add(win, "show-transfers", |w| w.toggle_drawer("transfers"));
    add(win, "show-console", |w| w.toggle_drawer("console"));
    add(win, "preferences", |w| crate::ui::prefs::open(w, None));
    add(win, "about", about);
    // The update dialog, from the rail's indicator and the main menu. It
    // does nothing in an install the app never updates (ui/updates.rs).
    add(win, "updates", |w| w.show_update());
    add(win, "show-help-overlay", shortcuts);
    add(win, "go-up", |w| w.active_pane().go_up());
    add(win, "back", |w| w.active_pane().go_back());
    add(win, "forward", |w| w.active_pane().go_forward());
    add(win, "reload", |w| w.active_pane().reload());
    add(win, "location", |w| w.active_pane().edit_location());
    add(win, "filter", |w| w.active_pane().toggle_filter());
    add(win, "new-folder", |w| w.active_pane().new_folder());
    add(win, "info", |w| w.active_pane().info());
    add(win, "transfer", |w| {
        let side = w.active.get();
        w.transfer_selection(side);
    });
    add(win, "edit", |w| {
        let side = if w.active_pane().is_local() { Side::Remote } else { w.active.get() };
        if let Some(e) = w.pane(side).selected().into_iter().next() {
            w.edit_remote(side, e);
        }
    });
    add(win, "focus-local", |w| {
        w.set_active_side(Side::Local);
        w.local.focus_list();
    });
    add(win, "focus-remote", |w| {
        w.set_active_side(Side::Remote);
        w.remote.focus_list();
    });

    let settings = crate::config::get();
    let hidden = gio::SimpleAction::new_stateful("show-hidden", None, &settings.show_hidden.to_variant());
    let me = Rc::downgrade(win);
    hidden.connect_activate(move |a, _| {
        let on = !a.state().and_then(|v| v.get::<bool>()).unwrap_or(false);
        a.set_state(&on.to_variant());
        crate::config::update(|s| s.show_hidden = on);
        if let Some(me) = me.upgrade() {
            me.local.refilter();
            me.remote.refilter();
            me.update_status();
        }
    });
    win.window.add_action(&hidden);
    let bar = gio::SimpleAction::new_stateful("show-status-bar", None, &settings.show_status_bar.to_variant());
    let me = Rc::downgrade(win);
    bar.connect_activate(move |a, _| {
        let on = !a.state().and_then(|v| v.get::<bool>()).unwrap_or(true);
        a.set_state(&on.to_variant());
        crate::config::update(|s| s.show_status_bar = on);
        if let Some(me) = me.upgrade() {
            me.main_view.set_reveal_bottom_bars(on);
        }
    });
    win.window.add_action(&bar);

    // Ctrl+1 to Ctrl+9: the rail's sites in order.
    let site = gio::SimpleAction::new("site", Some(glib::VariantTy::INT32));
    let me = Rc::downgrade(win);
    site.connect_activate(move |_, v| {
        let (Some(me), Some(n)) = (me.upgrade(), v.and_then(|v| v.get::<i32>())) else { return };
        let id = me.sites.borrow().get(n as usize).map(|s| s.id.clone());
        if let Some(id) = id {
            me.pick_site(&id);
        }
    });
    win.window.add_action(&site);

    let app = &win.app;
    let accels: &[(&str, &[&str])] = &[
        ("win.quick-connect", &["<Control>k"]),
        ("win.add-site", &["<Control>n"]),
        ("win.disconnect", &["<Control>d"]),
        ("win.synchronize", &["<Control><Shift>s"]),
        ("win.show-transfers", &["<Control><Shift>t"]),
        ("win.show-console", &["<Control><Shift>c"]),
        ("win.preferences", &["<Control>comma"]),
        ("win.show-help-overlay", &["<Control>question"]),
        ("win.go-up", &["<Alt>Up"]),
        ("win.back", &["<Alt>Left"]),
        ("win.forward", &["<Alt>Right"]),
        ("win.reload", &["F5", "<Control>r"]),
        ("win.location", &["<Control>l"]),
        ("win.filter", &["<Control>f"]),
        ("win.new-folder", &["<Control><Shift>n"]),
        ("win.info", &["<Control>i"]),
        ("win.transfer", &["<Control>u"]),
        ("win.edit", &["<Control>e"]),
        ("win.show-hidden", &["<Control>h"]),
        ("win.focus-local", &["<Control>bracketleft"]),
        ("win.focus-remote", &["<Control>bracketright"]),
        ("window.close", &["<Control>w"]),
        ("app.quit", &["<Control>q"]),
    ];
    for (action, keys) in accels {
        app.set_accels_for_action(action, keys);
    }
    for n in 0..9 {
        app.set_accels_for_action(&format!("win.site({n})"), &[&format!("<Control>{}", n + 1)]);
    }
}

fn about(win: &Rc<Win>) {
    crate::ui::about::open_window(win.window.upcast_ref());
}

fn shortcuts(win: &Rc<Win>) {
    let sections: [(String, Vec<(String, &str)>); 4] = [
        (
            i18n("Sites"),
            vec![
                (i18n("Quick Connect"), "<Control>k"),
                (i18n("Add Site"), "<Control>n"),
                (i18n("Show Site 1 to 9"), "<Control>1"),
                (i18n("Disconnect"), "<Control>d"),
                (i18n("Synchronize"), "<Control><Shift>s"),
            ],
        ),
        (
            i18n("Files"),
            vec![
                (i18n("Preview"), "space"),
                (i18n("Upload or Download Selection"), "<Control>u"),
                (i18n("Open in Editor"), "<Control>e"),
                (i18n("New Folder"), "<Control><Shift>n"),
                (i18n("Rename"), "F2"),
                (i18n("Delete"), "Delete"),
                (i18n("Info and Permissions"), "<Control>i"),
            ],
        ),
        (
            i18n("Navigation"),
            vec![
                (i18n("Enter Location"), "<Control>l"),
                (i18n("Filter"), "<Control>f"),
                (i18n("Parent Folder"), "<Alt>Up"),
                (i18n("Back"), "<Alt>Left"),
                (i18n("Forward"), "<Alt>Right"),
                (i18n("Reload"), "F5"),
                (i18n("Show Hidden Files"), "<Control>h"),
                (i18n("This Computer Pane"), "<Control>bracketleft"),
                (i18n("Server Pane"), "<Control>bracketright"),
            ],
        ),
        (
            i18n("Window"),
            vec![
                (i18n("Transfers"), "<Control><Shift>t"),
                (i18n("Console"), "<Control><Shift>c"),
                (i18n("Settings"), "<Control>comma"),
                (i18n("Keyboard Shortcuts"), "<Control>question"),
                (i18n("Quit"), "<Control>q"),
            ],
        ),
    ];
    let esc = |s: &str| glib::markup_escape_text(s).to_string();
    let mut xml = String::from(
        r#"<interface><object class="GtkShortcutsWindow" id="w"><property name="modal">1</property><child><object class="GtkShortcutsSection"><property name="section-name">main</property>"#,
    );
    for (title, items) in &sections {
        xml.push_str(&format!(
            r#"<child><object class="GtkShortcutsGroup"><property name="title">{}</property>"#,
            esc(title)
        ));
        for (t, accel) in items {
            xml.push_str(&format!(
                r#"<child><object class="GtkShortcutsShortcut"><property name="title">{}</property><property name="accelerator">{}</property></object></child>"#,
                esc(t),
                esc(accel)
            ));
        }
        xml.push_str("</object></child>");
    }
    xml.push_str("</object></child></object></interface>");
    let builder = gtk::Builder::from_string(&xml);
    if let Some(w) = builder.object::<gtk::Window>("w") {
        w.set_transient_for(Some(&win.window));
        w.present();
    }
}
