//! Dragging files between the panes, and in from Files. A drop on a folder
//! row lands in that folder; anywhere else, in the folder the pane shows.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use super::{Pane, Row};

/// What a server pane's drag carries.
const PANE_DRAG: &str = "cargo:pane-selection";

/// The list item a cell's widget shows, for a drop to find its row.
const ITEM_KEY: &str = "cargo-list-item";

/// Remember which list item `child` shows.
pub(super) fn tag_cell(child: &gtk::Widget, item: &gtk::ListItem) {
    // SAFETY: ITEM_KEY is only ever set and read as this type.
    unsafe { child.set_data(ITEM_KEY, item.downgrade()) };
}

/// Drag the selection to the other pane; drop files from Files onto a
/// server pane to upload them.
pub(super) fn install(pane: &Rc<Pane>) {
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    let me = Rc::downgrade(pane);
    drag.connect_prepare(move |_, _, _| {
        let me = me.upgrade()?;
        let sel = me.selected();
        if sel.is_empty() || !me.is_connected() {
            return None;
        }
        let win = me.win.borrow().upgrade()?;
        win.set_drag(me.side, sel.clone());
        if me.is_local() {
            let files: Vec<gio::File> = sel.iter().map(|e| gio::File::for_path(me.path_of(&e.name))).collect();
            let list = gdk::FileList::from_array(&files);
            Some(gdk::ContentProvider::for_value(&list.to_value()))
        } else {
            // A token: what was dragged is kept in the window (set_drag).
            Some(gdk::ContentProvider::for_value(&PANE_DRAG.to_value()))
        }
    });
    let me = Rc::downgrade(pane);
    drag.connect_drag_end(move |_, _, _| {
        if let Some(win) = me.upgrade().and_then(|p| p.win.borrow().upgrade()) {
            // After the drop has been handled: a drag that ended anywhere
            // else leaves nothing behind for the next one.
            glib::idle_add_local_once(move || win.clear_drag());
        }
    });
    pane.view.add_controller(drag);

    let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    drop.set_types(&[gdk::FileList::static_type(), glib::Type::STRING]);
    // The folder row under the pointer, lit while it is.
    let lit: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();

    let (me, l) = (Rc::downgrade(pane), lit.clone());
    let hover = move |t: &gtk::DropTarget, x: f64, y: f64| {
        let Some(me) = me.upgrade() else { return gdk::DragAction::empty() };
        if !me.accepts(t) {
            light(&l, None);
            return gdk::DragAction::empty();
        }
        let folder = me.folder_at(x, y);
        // The pane's own outline gives way to the folder's.
        if folder.is_some() {
            me.root.unset_state_flags(gtk::StateFlags::DROP_ACTIVE);
        } else {
            me.root.set_state_flags(gtk::StateFlags::DROP_ACTIVE, false);
        }
        light(&l, folder.map(|(_, w)| w));
        gdk::DragAction::COPY
    };
    drop.connect_enter(hover.clone());
    drop.connect_motion(hover);
    let l = lit.clone();
    drop.connect_leave(move |_| light(&l, None));

    let me = Rc::downgrade(pane);
    drop.connect_drop(move |t, value, x, y| {
        light(&lit, None);
        let Some(me) = me.upgrade() else { return false };
        let Some(win) = me.win.borrow().upgrade() else { return false };
        if !me.accepts(t) {
            return false;
        }
        let into = me.folder_at(x, y).map(|(row, _)| me.path_of(&row.entry.name));
        if let Ok(list) = value.get::<gdk::FileList>() {
            if me.is_local() {
                return false;
            }
            let paths: Vec<std::path::PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            win.upload_paths(me.side, paths, into);
            return true;
        }
        if value.get::<String>().is_ok_and(|s| s == PANE_DRAG) {
            return win.transfer_drag(me.side, into);
        }
        false
    });
    pane.root.add_controller(drop);
}

/// Light `row` as the drop's folder, and put out the one lit before.
fn light(lit: &RefCell<Option<gtk::Widget>>, row: Option<gtk::Widget>) {
    let mut lit = lit.borrow_mut();
    if *lit == row {
        return;
    }
    if let Some(old) = lit.take() {
        old.remove_css_class("drop-folder");
    }
    if let Some(new) = &row {
        new.add_css_class("drop-folder");
    }
    *lit = row;
}

impl Pane {
    /// Whether the drag `t` holds can land here: the other pane's files,
    /// or files from outside onto a server.
    fn accepts(&self, t: &gtk::DropTarget) -> bool {
        if !self.is_connected() {
            return false;
        }
        let Some(win) = self.win.borrow().upgrade() else { return false };
        if let Some(from) = win.drag_side() {
            return from != self.side;
        }
        !self.is_local()
            && t.current_drop()
                .is_some_and(|d| d.formats().contains_type(gdk::FileList::static_type()))
    }

    /// The folder row at (`x`, `y`) of the pane, and the row's widget.
    fn folder_at(&self, x: f64, y: f64) -> Option<(Row, gtk::Widget)> {
        let p = self.root.compute_point(&self.view, &graphene::Point::new(x as f32, y as f32))?;
        let mut w = self.view.pick(p.x() as f64, p.y() as f64, gtk::PickFlags::DEFAULT);
        let row_widget = loop {
            let widget = w?;
            if widget == *self.view.upcast_ref::<gtk::Widget>() {
                return None;
            }
            if widget.css_name() == "row" {
                break widget;
            }
            w = widget.parent();
        };
        // Any of the row's cells knows its item: the first one is asked.
        let child = row_widget.first_child()?.first_child()?;
        // SAFETY: ITEM_KEY is only ever set and read as this type (tag_cell).
        let item = unsafe { child.data::<glib::WeakRef<gtk::ListItem>>(ITEM_KEY)?.as_ref().upgrade()? };
        let row = item
            .item()
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|b| b.borrow::<Row>().clone())?;
        row.entry.is_dir.then_some((row, row_widget))
    }
}
