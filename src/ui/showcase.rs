//! Screenshots of the app's own windows, for checking a layout without a
//! person at the screen: CARGO_FTP_SHOWCASE=<png> captures the main
//! window three seconds after launch; CARGO_FTP_SHOWCASE_SETTINGS=<page>
//! opens Settings on that page first and captures it instead;
//! CARGO_FTP_SHOWCASE_DRAWER=transfers|console opens the drawer.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::ui::window::Win;

pub fn capture(widget: &impl IsA<gtk::Widget>, path: &str) -> bool {
    let w = widget.width();
    let h = widget.height();
    if w == 0 || h == 0 {
        eprintln!("showcase: nothing to render");
        return false;
    }
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let Some(node) = snapshot.to_node() else { return false };
    let Some(renderer) = widget.native().and_then(|n| n.renderer()) else { return false };
    let texture = renderer.render_texture(&node, None);
    texture.save_to_png(path).is_ok()
}

pub fn arm(win: &Rc<Win>) {
    let Ok(path) = std::env::var("CARGO_FTP_SHOWCASE") else { return };
    if let Ok(page) = std::env::var("CARGO_FTP_DRAWER_SHOWCASE").or_else(|_| std::env::var("CARGO_FTP_SHOWCASE_DRAWER")) {
        win.set_drawer(Some(&page));
    }
    let settings = std::env::var("CARGO_FTP_SHOWCASE_SETTINGS").ok();
    let w = win.clone();
    if let Some(page) = settings.clone() {
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            crate::ui::prefs::open(&w, Some(&page));
        });
    }
    let w = win.clone();
    let delay = std::env::var("CARGO_FTP_SHOWCASE_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(3000);
    glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
        let ok = if settings.is_some() {
            crate::ui::prefs::window().map(|pw| pw.content().map(|c| capture(&c, &path)).unwrap_or(false)).unwrap_or(false)
        } else {
            w.window.content().map(|c| capture(&c, &path)).unwrap_or(false)
        };
        eprintln!("showcase: {}", if ok { "saved" } else { "failed" });
        if std::env::var_os("CARGO_FTP_SHOWCASE_STAY").is_none() {
            w.app.quit();
        }
    });
}
