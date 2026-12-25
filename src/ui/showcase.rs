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

fn dump(w: &gtk::Widget, depth: usize) {
    if depth > 14 {
        return;
    }
    let b = w.compute_bounds(&w.root().map(|r| r.upcast::<gtk::Widget>()).unwrap_or_else(|| w.clone()));
    eprintln!(
        "{}{} <{}> {:?} vis={} {:?}",
        "  ".repeat(depth),
        w.type_().name(),
        w.css_name(),
        w.css_classes(),
        w.is_visible(),
        b.map(|b| (b.x() as i32, b.y() as i32, b.width() as i32, b.height() as i32))
    );
    let mut c = w.first_child();
    while let Some(ch) = c {
        dump(&ch, depth + 1);
        c = ch.next_sibling();
    }
}

pub fn arm(win: &Rc<Win>) {
    let Ok(path) = std::env::var("CARGO_FTP_SHOWCASE") else { return };
    if let Ok(page) = std::env::var("CARGO_FTP_DRAWER_SHOWCASE").or_else(|_| std::env::var("CARGO_FTP_SHOWCASE_DRAWER")) {
        win.set_drawer(Some(&page));
    }
    if let Some((w, h)) = std::env::var("CARGO_FTP_SHOWCASE_SIZE")
        .ok()
        .and_then(|v| v.split_once('x').map(|(a, b)| (a.parse().ok(), b.parse().ok())))
        .and_then(|(a, b)| Some((a?, b?)))
    {
        win.window.unmaximize();
        win.window.set_default_size(w, h);
    }
    if let Ok(action) = std::env::var("CARGO_FTP_SHOWCASE_ACTION") {
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            // "name:target" passes a string target.
            match action.split_once(':') {
                // The rail's own actions live on the rail.
                Some((name, target)) if name.starts_with("rail.") => {
                    let _ = WidgetExt::activate_action(&w.rail.root, name, Some(&target.to_variant()));
                }
                Some((name, target)) => {
                    gtk::prelude::ActionGroupExt::activate_action(&w.window, name, Some(&target.to_variant()))
                }
                None => gtk::prelude::ActionGroupExt::activate_action(&w.window, &action, None),
            }
        });
    }
    // CARGO_FTP_SHOWCASE_RESIZE=WxH: resize the window once it is up.
    if let Some((w, h)) = std::env::var("CARGO_FTP_SHOWCASE_RESIZE")
        .ok()
        .and_then(|v| v.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
    {
        let win = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            win.window.set_default_size(w, h);
        });
    }
    // CARGO_FTP_SHOWCASE_SORT=<column id>: sort the left pane by that
    // column, last first, as clicks on its heading do.
    if let Ok(id) = std::env::var("CARGO_FTP_SHOWCASE_SORT") {
        let view = win.local.view.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            let col = view
                .columns()
                .iter::<gtk::ColumnViewColumn>()
                .flatten()
                .find(|c| c.id().as_deref() == Some(id.as_str()));
            view.sort_by_column(col.as_ref(), gtk::SortType::Descending);
        });
    }
    // CARGO_FTP_SHOWCASE_SCROLL=<0..1>: scroll every scrolled view, a
    // dialog's included, that far down just before the capture.
    if let Some(f) = std::env::var("CARGO_FTP_SHOWCASE_SCROLL").ok().and_then(|v| v.parse::<f64>().ok()) {
        let w = win.clone();
        let delay: u64 = std::env::var("CARGO_FTP_SHOWCASE_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(3000);
        glib::timeout_add_local_once(std::time::Duration::from_millis(delay.saturating_sub(400)), move || {
            fn walk(w: &gtk::Widget, f: f64) {
                if let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
                    let a = s.vadjustment();
                    a.set_value((a.upper() - a.page_size()) * f);
                }
                let mut c = w.first_child();
                while let Some(ch) = c {
                    walk(&ch, f);
                    c = ch.next_sibling();
                }
            }
            walk(w.window.upcast_ref(), f);
        });
    }
    // CARGO_FTP_SHOWCASE_LEFT=<site id>: that site in the left pane.
    if let Ok(id) = std::env::var("CARGO_FTP_SHOWCASE_LEFT") {
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            w.open_site(&id, crate::ui::pane::Side::Local);
        });
    }
    // CARGO_FTP_SHOWCASE_COPY=<name>: select it in the left pane and copy
    // it to the right one.
    if let Ok(name) = std::env::var("CARGO_FTP_SHOWCASE_COPY") {
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(2500), move || {
            w.local.reveal(&name);
            w.transfer_selection(crate::ui::pane::Side::Local);
        });
    }
    if let Ok(paths) = std::env::var("CARGO_FTP_SHOWCASE_UPLOAD") {
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(2000), move || {
            w.upload_paths(crate::ui::pane::Side::Remote, paths.split(':').map(std::path::PathBuf::from).collect(), None);
        });
    }
    // CARGO_FTP_SHOWCASE_EMOJI=<open s>,<close s>: open the emoji picker,
    // capture it, close it, and print the resident memory at each step.
    if let Ok(v) = std::env::var("CARGO_FTP_SHOWCASE_EMOJI") {
        let (open, close) = v
            .split_once(',')
            .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
            .unwrap_or((2, 5));
        let rss = || {
            std::fs::read_to_string("/proc/self/status")
                .ok()
                .map(|s| {
                    s.lines()
                        .filter(|l| l.starts_with("VmRSS") || l.starts_with("RssAnon") || l.starts_with("RssFile") || l.starts_with("RssShmem"))
                        .map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default()
        };
        let rss = std::rc::Rc::new(rss);
        let cycles: u64 = std::env::var("CARGO_FTP_SHOWCASE_EMOJI_CYCLES").ok().and_then(|c| c.parse().ok()).unwrap_or(1);
        for cycle in 0..cycles {
            let base = cycle * (close + 6);
            let (w, r) = (win.clone(), rss.clone());
            glib::timeout_add_local_once(std::time::Duration::from_secs(base + open), move || {
                eprintln!("emoji: cycle {cycle} before: {}", r());
                crate::ui::emoji::pick(&w.window, |e| eprintln!("picked {e}"));
            });
            let (w, r) = (win.clone(), rss.clone());
            glib::timeout_add_local_once(std::time::Duration::from_secs(base + close), move || {
                eprintln!("emoji: cycle {cycle} open: {}", r());
                if cycle == 0 {
                    if let Ok(path) = std::env::var("CARGO_FTP_SHOWCASE") {
                        capture(&w.window, &path);
                    }
                }
                if let Some(d) = w.window.visible_dialog() {
                    d.close();
                }
                for after in [4u64, 25] {
                    let r = r.clone();
                    glib::timeout_add_local_once(std::time::Duration::from_secs(after), move || {
                        eprintln!("emoji: cycle {cycle} closed +{after}s: {}", r());
                    });
                }
            });
        }
        return;
    }
    // CARGO_FTP_SHOWCASE_MENU=<x>,<y>: open the local pane's menu for its
    // first row there and capture the menu itself (its own surface).
    // CARGO_FTP_SHOWCASE_MENU_CLICK=<label>: then click that entry and say
    // which dialog it opened.
    if let Ok(at) = std::env::var("CARGO_FTP_SHOWCASE_MENU") {
        let (x, y) = at
            .split_once(',')
            .and_then(|(a, b)| Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?)))
            .unwrap_or((40.0, 40.0));
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            w.local.focus_list();
            w.local.row_menu_at(0, x, y);
        });
        let w = win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(3000), move || {
            let mut child = w.local.view.first_child();
            while let Some(c) = child {
                if c.is::<gtk::Popover>() {
                    let path = std::env::var("CARGO_FTP_SHOWCASE").unwrap_or_default();
                    eprintln!("showcase: menu {} height {}", if capture(&c, &path) { "saved" } else { "failed" }, c.height());
                    if let Ok(wanted) = std::env::var("CARGO_FTP_SHOWCASE_MENU_CLICK") {
                        let mut stack = vec![c.clone()];
                        while let Some(x) = stack.pop() {
                            if let Some(b) = x.downcast_ref::<gtk::Button>() {
                                let label = b.child().and_then(|l| l.first_child()).and_downcast::<gtk::Label>();
                                if label.is_some_and(|l| l.text() == wanted) {
                                    b.emit_clicked();
                                }
                            }
                            let mut k = x.first_child();
                            while let Some(kk) = k {
                                stack.push(kk.clone());
                                k = kk.next_sibling();
                            }
                        }
                    }
                }
                child = c.next_sibling();
            }
            let w = w.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
                let dialog = w.window.visible_dialog();
                let heading = dialog.and_downcast::<adw::AlertDialog>().and_then(|d| d.heading());
                eprintln!("showcase: dialog {heading:?}");
                w.app.quit();
            });
        });
        return;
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
        if std::env::var_os("CARGO_FTP_SHOWCASE_TREE").is_some() {
            dump(w.window.upcast_ref(), 0);
        }
        // CARGO_FTP_SHOWCASE_WINDOW=<title>: capture that window instead,
        // with CARGO_FTP_SHOWCASE_PAGE=<tag> pushed in its navigation view.
        if let Ok(title) = std::env::var("CARGO_FTP_SHOWCASE_WINDOW") {
            let windows = gtk::Window::toplevels();
            for i in 0..windows.n_items() {
                let Some(win) = windows.item(i).and_downcast::<gtk::Window>() else { continue };
                if win.title().as_deref() == Some(title.as_str()) {
                    eprintln!("showcase: {}", if capture(&win, &path) { "saved" } else { "failed" });
                }
            }
            w.app.quit();
            return;
        }
        let ok = if settings.is_some() {
            crate::ui::prefs::window().map(|pw| capture(&pw, &path)).unwrap_or(false)
        } else {
            capture(&w.window, &path)
        };
        eprintln!("showcase: {}", if ok { "saved" } else { "failed" });
        if std::env::var_os("CARGO_FTP_SHOWCASE_STAY").is_none() {
            w.app.quit();
        }
    });
}
