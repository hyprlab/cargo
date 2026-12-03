//! Context menus built from plain widgets, as Hylki builds its own.
//!
//! GTK's `GtkPopoverMenu` puts its items in a scrolled window of its own,
//! which can cap the menu's height well before the screen ends and show a
//! scroll bar over a menu that would have fit. These menus size to their
//! items; they scroll only when a menu is taller than the monitor it is on.

use adw::prelude::*;
use gtk::{gdk, glib};

/// One entry: a label and the action it runs (`pane.rename`,
/// `rail.connect` with a target, `win.show-hidden` as a check).
pub struct Item {
    label: String,
    action: String,
    target: Option<glib::Variant>,
}

impl Item {
    pub fn new(label: impl Into<String>, action: &str) -> Item {
        Item {
            label: label.into(),
            action: action.to_string(),
            target: None,
        }
    }

    pub fn with_target(label: impl Into<String>, action: &str, target: glib::Variant) -> Item {
        Item {
            label: label.into(),
            action: action.to_string(),
            target: Some(target),
        }
    }
}

/// The state of a stateful boolean action reachable from `widget`, for a
/// check mark. Only the window's own (`win.`) actions are looked up.
fn checked(widget: &gtk::Widget, action: &str) -> Option<bool> {
    let name = action.strip_prefix("win.")?;
    let window = widget.root().and_downcast::<gtk::ApplicationWindow>()?;
    window.lookup_action(name)?.state()?.get::<bool>()
}

/// Build the menu, parented to `parent` and pointing at `at` (in
/// `parent`'s coordinates). Shown with `popup()`; it unparents itself once
/// closed.
pub fn build(parent: &impl IsA<gtk::Widget>, sections: Vec<Vec<Item>>) -> gtk::Popover {
    let pop = gtk::Popover::new();
    pop.add_css_class("menu");
    pop.add_css_class("context-menu");
    pop.set_has_arrow(false);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let sections: Vec<Vec<Item>> = sections.into_iter().filter(|s| !s.is_empty()).collect();
    let n = sections.len();
    for (i, section) in sections.into_iter().enumerate() {
        for item in section {
            let button = gtk::Button::new();
            button.add_css_class("flat");
            button.add_css_class("menu-item");
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::new(Some(&item.label));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            line.append(&label);
            if let Some(on) = checked(parent.upcast_ref(), &item.action) {
                let tick = gtk::Image::from_icon_name("object-select-symbolic");
                tick.set_opacity(if on { 1.0 } else { 0.0 });
                line.append(&tick);
            }
            button.set_child(Some(&line));
            let (action, target) = (item.action.clone(), item.target.clone());
            let p = pop.downgrade();
            button.connect_clicked(move |b| {
                // Closed first: the action may open a dialog of its own.
                if let Some(p) = p.upgrade() {
                    p.popdown();
                }
                let _ = b.activate_action(&action, target.as_ref());
            });
            column.append(&button);
        }
        if i + 1 < n {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.add_css_class("menu-separator");
            column.append(&sep);
        }
    }
    // Up and Down move along the entries, as in GTK's own menus.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(|c, key, _, _| {
        let Some(w) = c.widget() else { return glib::Propagation::Proceed };
        let dir = match key {
            gdk::Key::Down => gtk::DirectionType::TabForward,
            gdk::Key::Up => gtk::DirectionType::TabBackward,
            _ => return glib::Propagation::Proceed,
        };
        w.child_focus(dir);
        glib::Propagation::Stop
    });
    column.add_controller(keys);

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_propagate_natural_width(true);
    scroller.set_max_content_height(screen_height(parent.upcast_ref()));
    scroller.set_child(Some(&column));
    pop.set_child(Some(&scroller));
    pop.set_parent(parent);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop
}

/// Show a menu at a point in `parent`.
pub fn popup_at(parent: &impl IsA<gtk::Widget>, sections: Vec<Vec<Item>>, x: f64, y: f64) {
    let pop = build(parent, sections);
    pop.set_halign(gtk::Align::Start);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.popup();
}

/// The monitor's height, less a margin for the panel and the popover's
/// own frame: the most a menu shows before it scrolls.
fn screen_height(widget: &gtk::Widget) -> i32 {
    let monitor = widget
        .native()
        .and_then(|n| n.surface())
        .and_then(|s| s.display().monitor_at_surface(&s))
        .or_else(|| {
            gdk::Display::default()
                .and_then(|d| d.monitors().item(0))
                .and_downcast::<gdk::Monitor>()
        });
    monitor.map_or(800, |m| m.geometry().height() - 96).max(200)
}

/// Entries with string targets, for menus that act on one site.
pub fn targeted(label: impl Into<String>, action: &str, id: &str) -> Item {
    Item::with_target(label, action, id.to_variant())
}
