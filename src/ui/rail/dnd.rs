//! Reordering the rail's sites by dragging their circles. One drop target
//! covers the whole list and finds the gap from the pointer, and an accent
//! line drawn over the list shows where the site will land.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use super::{RailEvent, CIRCLE};

/// What a site's drag carries: this marker, a tab, and the site's id.
const SITE_DRAG: &str = "cargo:site\t";

/// How near the scroller's top or bottom edge a drag scrolls the rail, and
/// how far it moves at most each frame.
const EDGE: f64 = 32.0;
const STEP: f64 = 8.0;

/// Let a site's row be picked up by its circle.
pub(super) fn drag_source(row: &gtk::ListBoxRow, id: &str) {
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::MOVE);
    let payload = format!("{SITE_DRAG}{id}");
    let r = row.downgrade();
    drag.connect_prepare(move |src, x, y| {
        let row = r.upgrade()?;
        // The circle alone under the pointer, held where it was grabbed.
        if let Some(circle) = row.child().and_downcast::<gtk::Overlay>().and_then(|o| o.child()) {
            let (dx, dy) = circle
                .compute_bounds(&row)
                .map_or((0.0, 0.0), |b| (f64::from(b.x()), f64::from(b.y())));
            src.set_icon(Some(&gtk::WidgetPaintable::new(Some(&circle))), (x - dx) as i32, (y - dy) as i32);
        }
        Some(gdk::ContentProvider::for_value(&payload.to_value()))
    });
    let r = row.downgrade();
    drag.connect_drag_begin(move |_, _| {
        if let Some(row) = r.upgrade() {
            row.add_css_class("rail-dragged");
        }
    });
    let r = row.downgrade();
    drag.connect_drag_end(move |_, _, _| {
        if let Some(row) = r.upgrade() {
            row.remove_css_class("rail-dragged");
        }
    });
    row.add_controller(drag);
}

/// The list with the insertion line over it, taking up no room of its own.
pub(super) fn with_drop_line(list: &gtk::ListBox) -> (gtk::Overlay, gtk::Box) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.add_css_class("rail-drop-line");
    line.set_halign(gtk::Align::Center);
    line.set_valign(gtk::Align::Start);
    line.set_size_request(CIRCLE, 2);
    line.set_can_target(false);
    line.set_visible(false);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(list));
    overlay.add_overlay(&line);
    (overlay, line)
}

/// Take site drags on `list`, whose `rows` show the sites `ids` in order,
/// and ask for the move on a drop. `scroller` is scrolled while the pointer
/// is near its top or bottom edge.
pub(super) fn drop_target(
    list: &gtk::ListBox,
    line: &gtk::Box,
    scroller: &gtk::ScrolledWindow,
    rows: Vec<gtk::ListBoxRow>,
    ids: Vec<String>,
    on_event: Rc<dyn Fn(RailEvent)>,
) {
    let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    // Read as the drag comes in, so the hover knows which site it is.
    drop.set_preload(true);
    list.add_css_class("rail-drop-list");
    let rows = Rc::new(rows);
    let ids = Rc::new(ids);

    // The dragged site's place, and the gap at `y` it would move to.
    let aim = {
        let rows = rows.clone();
        let ids = ids.clone();
        move |t: &gtk::DropTarget, list: &gtk::Widget, y: f64| -> Option<(usize, usize)> {
            let payload = t.value()?.get::<String>().ok()?;
            let id = payload.strip_prefix(SITE_DRAG)?;
            let from = ids.iter().position(|i| i == id)?;
            let gap = rows
                .iter()
                .filter_map(|r| r.compute_bounds(list))
                .take_while(|b| y > f64::from(b.y() + b.height() / 2.0))
                .count();
            Some((from, gap))
        }
    };
    let scroll = Scroll::new(scroller);

    let (a, l, r, s) = (aim.clone(), line.clone(), rows.clone(), scroll.clone());
    drop.connect_motion(move |t, _, y| {
        let Some(list) = t.widget() else { return gdk::DragAction::empty() };
        let Some((from, gap)) = a(t, &list, y) else {
            l.set_visible(false);
            s.set(0.0);
            return gdk::DragAction::empty();
        };
        s.follow(&list, y);
        // A gap either side of the site itself leaves it where it is.
        match gap_y(&r, &list, gap).filter(|_| gap != from && gap != from + 1) {
            Some(ly) => {
                l.set_margin_top((ly - 1.0).max(0.0) as i32);
                l.set_visible(true);
            }
            None => l.set_visible(false),
        }
        gdk::DragAction::MOVE
    });
    let (l, s) = (line.clone(), scroll.clone());
    drop.connect_leave(move |_| {
        l.set_visible(false);
        s.set(0.0);
    });
    let l = line.clone();
    drop.connect_drop(move |t, _, _, y| {
        l.set_visible(false);
        scroll.set(0.0);
        let Some(list) = t.widget() else { return false };
        let Some((from, gap)) = aim(t, &list, y) else { return false };
        if gap != from && gap != from + 1 {
            // Asked for once GTK is done with the drop: the move rebuilds
            // the rail, this target and its list with it.
            let (cb, id) = (on_event.clone(), ids[from].clone());
            glib::idle_add_local_once(move || cb(RailEvent::Reorder(id, gap)));
        }
        true
    });
    list.add_controller(drop);
}

/// Where the line for `gap` goes, in the list's coordinates: midway
/// between the rows either side, or just outside the first or last.
fn gap_y(rows: &[gtk::ListBoxRow], list: &gtk::Widget, gap: usize) -> Option<f64> {
    let bounds = |i: usize| rows.get(i).and_then(|r| r.compute_bounds(list));
    let y = match (gap.checked_sub(1).and_then(bounds), bounds(gap)) {
        (Some(u), Some(l)) => (u.y() + u.height() + l.y()) / 2.0,
        (Some(u), None) => u.y() + u.height() + 2.0,
        (None, Some(l)) => l.y() - 2.0,
        (None, None) => return None,
    };
    Some(f64::from(y))
}

/// Scrolling the rail while a drag rests near its top or bottom edge,
/// which no pointer wheel can do mid-drag.
#[derive(Clone)]
struct Scroll {
    // Weak: the scroller holds the list, which holds the target holding this.
    scroller: glib::WeakRef<gtk::ScrolledWindow>,
    speed: Rc<Cell<f64>>,
    tick: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Scroll {
    fn new(scroller: &gtk::ScrolledWindow) -> Scroll {
        Scroll { scroller: scroller.downgrade(), speed: Rc::default(), tick: Rc::default() }
    }

    /// Set the speed from the pointer at `y` on `list`.
    fn follow(&self, list: &gtk::Widget, y: f64) {
        let Some(scroller) = self.scroller.upgrade() else { return };
        let Some(p) = list.compute_point(&scroller, &gtk::graphene::Point::new(0.0, y as f32)) else {
            return;
        };
        let (y, h) = (f64::from(p.y()), f64::from(scroller.height()));
        let speed = if y < EDGE {
            -STEP * (EDGE - y) / EDGE
        } else if y > h - EDGE {
            STEP * (y - (h - EDGE)) / EDGE
        } else {
            0.0
        };
        self.set(speed);
    }

    fn set(&self, speed: f64) {
        self.speed.set(speed);
        if speed == 0.0 {
            if let Some(id) = self.tick.borrow_mut().take() {
                id.remove();
            }
            return;
        }
        if self.tick.borrow().is_some() {
            return;
        }
        let me = self.clone();
        let id = glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            // A rebuild mid-drag takes the list away with no leave.
            let Some(scroller) = me.scroller.upgrade().filter(|s| s.root().is_some()) else {
                me.tick.borrow_mut().take();
                return glib::ControlFlow::Break;
            };
            let adj = scroller.vadjustment();
            let max = adj.upper() - adj.page_size();
            adj.set_value((adj.value() + me.speed.get()).clamp(0.0, max.max(0.0)));
            glib::ControlFlow::Continue
        });
        *self.tick.borrow_mut() = Some(id);
    }
}
