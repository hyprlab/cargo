//! Reordering the rail's sites by dragging their circles. The dragged
//! site's slot empties, and as the pointer moves along the rail the circles
//! between that slot and the one under the pointer slide over to open a gap
//! there, so the rail shows the order a drop will leave. One drop target
//! covers the whole list and finds the gap from the pointer.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use super::RailEvent;

/// What a site's drag carries: this marker, a tab, and the site's id.
const SITE_DRAG: &str = "cargo:site\t";

/// How near the scroller's top or bottom edge a drag scrolls the rail, and
/// how far it moves at most each frame.
const EDGE: f64 = 32.0;
const STEP: f64 = 8.0;

thread_local! {
    /// The site being dragged, and its row: a rebuild mid-drag (a
    /// connection changing state) hands the new row over, so its slot stays
    /// empty until the drag ends.
    static DRAGGED: RefCell<Option<(String, glib::WeakRef<gtk::ListBoxRow>)>> = const { RefCell::new(None) };
    /// The slide's distance, one slot, which is only known once the rail
    /// is laid out.
    static SHIFT_CSS: OnceCell<(gtk::CssProvider, Cell<i32>)> = const { OnceCell::new() };
}

/// Let a site's row be picked up by its circle.
pub(super) fn drag_source(row: &gtk::ListBoxRow, id: &str) {
    DRAGGED.with_borrow_mut(|d| {
        if let Some((_, r)) = d.as_mut().filter(|(dragged, _)| dragged == id) {
            row.add_css_class("rail-dragged");
            *r = row.downgrade();
        }
    });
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
    let (r, id) = (row.downgrade(), id.to_string());
    drag.connect_drag_begin(move |_, drag| {
        let Some(row) = r.upgrade() else { return };
        row.add_css_class("rail-dragged");
        DRAGGED.with_borrow_mut(|d| *d = Some((id.clone(), row.downgrade())));
        // The drag's own word too: a rebuild mid-drag drops this source,
        // and its drag-end with it.
        drag.connect_cancel(|_, _| end_drag());
        drag.connect_dnd_finished(|_| end_drag());
    });
    drag.connect_drag_end(|_, _, _| end_drag());
    row.add_controller(drag);
}

/// Show the dragged site's circle again. After any move the drop asked for:
/// the rail is rebuilt first, and the circle comes back in its new slot.
fn end_drag() {
    glib::idle_add_local_once(|| {
        if let Some((_, row)) = DRAGGED.take() {
            if let Some(row) = row.upgrade() {
                row.remove_css_class("rail-dragged");
            }
        }
    });
}

/// Take site drags on `list`, whose `rows` show the sites `ids` in order,
/// and ask for the move on a drop. `scroller` is scrolled while the pointer
/// is near its top or bottom edge.
pub(super) fn drop_target(
    list: &gtk::ListBox,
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
    // The rows' middles where they rest, taken before anything slides: the
    // gap is found from these, so a row sliding under the pointer does not
    // move the gap back.
    let middles: Rc<RefCell<Option<Vec<f64>>>> = Rc::default();

    // The dragged site's place, and the gap at `y` it would move to.
    let aim = {
        let (rows, ids) = (rows.clone(), ids.clone());
        move |t: &gtk::DropTarget, list: &gtk::Widget, y: f64| -> Option<(usize, usize)> {
            let payload = t.value()?.get::<String>().ok()?;
            let id = payload.strip_prefix(SITE_DRAG)?;
            let from = ids.iter().position(|i| i == id)?;
            let mut middles = middles.borrow_mut();
            if middles.is_none() {
                let bounds: Vec<_> = rows.iter().filter_map(|r| r.compute_bounds(list)).collect();
                if let [a, b, ..] = bounds.as_slice() {
                    set_slot((b.y() - a.y()).round() as i32);
                }
                *middles = Some(bounds.iter().map(|b| f64::from(b.y() + b.height() / 2.0)).collect());
            }
            let gap = middles.as_ref()?.iter().take_while(|&&m| y > m).count();
            Some((from, gap))
        }
    };
    let scroll = Scroll::new(scroller);

    let (a, r, s) = (aim.clone(), rows.clone(), scroll.clone());
    drop.connect_motion(move |t, _, y| {
        let Some(list) = t.widget() else { return gdk::DragAction::empty() };
        let Some((from, gap)) = a(t, &list, y) else {
            slide(&r, None);
            s.set(0.0);
            return gdk::DragAction::empty();
        };
        s.follow(&list, y);
        slide(&r, Some((from, gap)));
        gdk::DragAction::MOVE
    });
    let (r, s) = (rows.clone(), scroll.clone());
    drop.connect_leave(move |_| {
        slide(&r, None);
        s.set(0.0);
    });
    drop.connect_drop(move |t, _, _, y| {
        scroll.set(0.0);
        let Some(list) = t.widget() else { return false };
        let Some((from, gap)) = aim(t, &list, y) else { return false };
        if gap == from || gap == from + 1 {
            return true;
        }
        // Asked for once GTK is done with the drop: the move rebuilds the
        // rail, this target and its list with it. The rows stay slid till
        // then, already showing the new order.
        let (cb, id) = (on_event.clone(), ids[from].clone());
        glib::idle_add_local_once(move || cb(RailEvent::Reorder(id, gap)));
        true
    });
    list.add_controller(drop);
}

/// Which way row `i` slides while the site at `from` is aimed at `gap`:
/// up (-1) or down (1) a slot to make room, or not at all.
fn shift(i: usize, from: usize, gap: usize) -> i32 {
    let to = if gap > from { gap - 1 } else { gap };
    if from < i && i <= to {
        -1
    } else if to <= i && i < from {
        1
    } else {
        0
    }
}

/// Slide the rows to open the gap `aim` (from, gap) asks for, or back to
/// rest. The slide itself is a CSS transition (styles.css).
fn slide(rows: &[gtk::ListBoxRow], aim: Option<(usize, usize)>) {
    for (i, row) in rows.iter().enumerate() {
        let way = aim.map_or(0, |(from, gap)| shift(i, from, gap));
        for (class, on) in [("rail-shift-up", way < 0), ("rail-shift-down", way > 0)] {
            if on {
                row.add_css_class(class);
            } else {
                row.remove_css_class(class);
            }
        }
    }
}

/// Make a slide one slot, `px` tall: the rows' own height and the space
/// between them, as the theme and the text scale lay them out.
fn set_slot(px: i32) {
    if px <= 0 {
        return;
    }
    SHIFT_CSS.with(|cell| {
        let (provider, current) = cell.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            (provider, Cell::new(0))
        });
        if current.replace(px) != px {
            provider.load_from_string(&format!(
                ".account-rail-list > row.rail-shift-up {{ transform: translateY(-{px}px); }}\n\
                 .account-rail-list > row.rail-shift-down {{ transform: translateY({px}px); }}"
            ));
        }
    });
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

#[cfg(test)]
mod tests {
    use super::shift;

    #[test]
    fn rows_make_room() {
        let ways = |from, gap| (0..5).map(|i| shift(i, from, gap)).collect::<Vec<_>>();
        // Down from the first slot to the gap before the fourth.
        assert_eq!(ways(0, 3), [0, -1, -1, 0, 0]);
        // Down to the end.
        assert_eq!(ways(1, 5), [0, 0, -1, -1, -1]);
        // Up from the fourth to the top.
        assert_eq!(ways(3, 0), [1, 1, 1, 0, 0]);
        // Either side of itself: nothing moves.
        assert_eq!(ways(2, 2), [0; 5]);
        assert_eq!(ways(2, 3), [0; 5]);
    }
}
