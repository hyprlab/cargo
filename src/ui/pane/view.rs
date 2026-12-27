//! The list itself: a column view of name, size, kind, date and
//! permissions, sorted by any column, with folders first in all but the
//! date's.

use std::cell::RefCell;
use std::cmp::Ordering;

use adw::prelude::*;
use gtk::glib;

use super::Side;
use crate::config::{Settings, Sort};
use crate::remote::Entry;
use crate::ui::{entry_icon, format_date, format_mode, format_size, kind_name};

/// One entry with what sorting and filtering need computed once.
#[derive(Clone)]
pub struct Row {
    pub entry: Entry,
    /// The name lowercased, for the filter.
    pub lower: String,
    key: glib::FilenameCollationKey,
}

impl Row {
    pub fn new(entry: Entry) -> Row {
        Row {
            lower: entry.name.to_lowercase(),
            key: glib::FilenameCollationKey::from(entry.name.as_str()),
            entry,
        }
    }
}

thread_local! {
    static FOLDER_SORTERS: RefCell<Vec<glib::WeakRef<gtk::CustomSorter>>> = const { RefCell::new(Vec::new()) };
}

fn row(obj: &glib::Object) -> Option<Row> {
    obj.downcast_ref::<glib::BoxedAnyObject>()
        .map(|b| b.borrow::<Row>().clone())
}

fn by<F>(f: F) -> gtk::CustomSorter
where
    F: Fn(&Row, &Row) -> Ordering + 'static,
{
    gtk::CustomSorter::new(move |a, b| match (row(a), row(b)) {
        (Some(a), Some(b)) => f(&a, &b).then_with(|| a.key.cmp(&b.key)).into(),
        _ => gtk::Ordering::Equal,
    })
}

/// "Folders first" changed in Settings: resort every list.
pub fn folders_first_changed() {
    FOLDER_SORTERS.with(|s| {
        for w in s.borrow().iter() {
            if let Some(sorter) = w.upgrade() {
                sorter.changed(gtk::SorterChange::Different);
            }
        }
    });
}

fn column(
    title: &str,
    id: &str,
    setup: impl Fn() -> gtk::Widget + 'static,
    bind: impl Fn(&gtk::Widget, &Row) + 'static,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let child = setup();
            child.set_hexpand(true);
            context_gestures(&child, item);
            super::dnd::tag_cell(&child, item);
            item.set_child(Some(&child));
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(child), Some(obj)) = (item.child(), item.item()) else { return };
        if let Some(r) = row(&obj) {
            bind(&child, &r);
        }
    });
    let col = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    col.set_id(Some(id));
    col.set_resizable(true);
    col
}

/// A right click (or a hold) on a cell opens the pane's menu for its row:
/// the row is selected first when it is not already, as in Files.
fn context_gestures(child: &gtk::Widget, item: &gtk::ListItem) {
    let open = {
        let li = item.downgrade();
        move |w: &gtk::Widget| {
            if let Some(li) = li.upgrade() {
                let _ = w.activate_action("pane.context", Some(&li.position().to_variant()));
            }
        }
    };
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_SECONDARY);
    let o = open.clone();
    click.connect_pressed(move |g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            o(&w);
        }
    });
    child.add_controller(click);
    let hold = gtk::GestureLongPress::new();
    hold.set_touch_only(true);
    hold.connect_pressed(move |g, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            open(&w);
        }
    });
    child.add_controller(hold);
}

fn text_cell(xalign: f32, classes: &'static [&'static str]) -> impl Fn() -> gtk::Widget {
    move || {
        let l = gtk::Label::new(None);
        l.set_xalign(xalign);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        for c in classes {
            l.add_css_class(c);
        }
        l.upcast()
    }
}

/// The column view over `model`, and the sorted model it shows, sorted as
/// that side was left.
pub fn build(side: Side, model: &impl IsA<gtk::gio::ListModel>) -> (gtk::ColumnView, gtk::SortListModel) {
    let view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    view.add_css_class("data-table");
    view.add_css_class("file-list");
    view.set_show_column_separators(false);
    view.set_reorderable(false);
    // No rubber band: it would start where a drag to the other pane should.
    view.set_enable_rubberband(false);

    let name = column(
        &crate::i18n::i18n("Name"),
        "name",
        || {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let img = gtk::Image::new();
            img.set_pixel_size(16);
            let l = gtk::Label::new(None);
            l.set_xalign(0.0);
            l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            b.append(&img);
            b.append(&l);
            b.upcast()
        },
        |w, r| {
            let img = w.first_child().and_downcast::<gtk::Image>();
            let label = w.last_child().and_downcast::<gtk::Label>();
            if let Some(img) = img {
                img.set_from_gicon(&entry_icon(&r.entry));
            }
            if let Some(l) = label {
                l.set_text(&r.entry.name);
                if r.entry.is_hidden() {
                    l.add_css_class("dim-label");
                } else {
                    l.remove_css_class("dim-label");
                }
            }
            let tip = r
                .entry
                .link_target
                .as_ref()
                .map(|t| format!("{} → {t}", r.entry.name));
            w.set_tooltip_text(tip.as_deref());
        },
    );
    name.set_expand(true);
    name.set_sorter(Some(&by(|_, _| Ordering::Equal)));

    let size = column(
        &crate::i18n::i18n("Size"),
        "size",
        text_cell(1.0, &["numeric", "dim-label"]),
        |w, r| {
            if let Some(l) = w.downcast_ref::<gtk::Label>() {
                l.set_text(&if r.entry.is_dir {
                    String::new()
                } else {
                    r.entry.size.map(format_size).unwrap_or_default()
                });
            }
        },
    );
    size.set_fixed_width(90);
    size.set_sorter(Some(&by(|a, b| a.entry.size.unwrap_or(0).cmp(&b.entry.size.unwrap_or(0)))));

    let kind = column(
        &crate::i18n::i18n("Kind"),
        "kind",
        text_cell(0.0, &["dim-label"]),
        |w, r| {
            if let Some(l) = w.downcast_ref::<gtk::Label>() {
                l.set_text(&kind_name(&r.entry));
            }
        },
    );
    kind.set_fixed_width(130);
    kind.set_sorter(Some(&by(|a, b| kind_name(&a.entry).cmp(&kind_name(&b.entry)))));

    let modified = column(
        &crate::i18n::i18n("Modified"),
        "modified",
        text_cell(0.0, &["numeric", "dim-label"]),
        |w, r| {
            if let Some(l) = w.downcast_ref::<gtk::Label>() {
                l.set_text(&format_date(r.entry.modified, crate::config::with(|s| s.date_style)));
            }
        },
    );
    modified.set_fixed_width(140);
    modified.set_sorter(Some(&by(|a, b| a.entry.modified.cmp(&b.entry.modified))));

    let perms = column(
        &crate::i18n::i18n("Permissions"),
        "permissions",
        text_cell(0.0, &["monospace", "dim-label", "caption"]),
        |w, r| {
            if let Some(l) = w.downcast_ref::<gtk::Label>() {
                l.set_text(&format_mode(r.entry.permissions, r.entry.is_dir));
            }
        },
    );
    perms.set_fixed_width(100);
    perms.set_sorter(Some(&by(|a, b| a.entry.permissions.cmp(&b.entry.permissions))));

    for c in [&name, &size, &kind, &modified, &perms] {
        view.append_column(c);
        keep_title_width(&view, c);
    }
    apply_column_settings(&view);
    restore_sort(&view, side, &name);

    // By date, a folder takes its place among the files: the newest item is
    // what that order is for, whatever it is.
    let columns = view.sorter().and_downcast::<gtk::ColumnViewSorter>().map(|s| s.downgrade());
    let by_date = move || {
        columns
            .as_ref()
            .and_then(|s| s.upgrade())
            .and_then(|s| s.primary_sort_column())
            .is_some_and(|c| c.id().as_deref() == Some("modified"))
    };
    let folders = gtk::CustomSorter::new(move |a, b| {
        if by_date() || !crate::config::with(|s| s.folders_first) {
            return gtk::Ordering::Equal;
        }
        match (row(a), row(b)) {
            (Some(a), Some(b)) => b.entry.is_dir.cmp(&a.entry.is_dir).into(),
            _ => gtk::Ordering::Equal,
        }
    });
    FOLDER_SORTERS.with(|s| s.borrow_mut().push(folders.downgrade()));
    let multi = gtk::MultiSorter::new();
    multi.append(folders);
    if let Some(s) = view.sorter() {
        multi.append(s);
    }
    let sorted = gtk::SortListModel::new(Some(model.clone().upcast()), Some(multi));
    (view, sorted)
}

fn saved_sort(s: &mut Settings, side: Side) -> &mut Sort {
    match side {
        Side::Local => &mut s.left_sort,
        Side::Remote => &mut s.right_sort,
    }
}

/// Sort as the side was left, and keep what a click on a heading changes.
/// A column that is gone or hidden falls back to the name: its heading
/// could not show what the list is sorted by.
fn restore_sort(view: &gtk::ColumnView, side: Side, name: &gtk::ColumnViewColumn) {
    let saved = saved_sort(&mut crate::config::get(), side).clone();
    let column = view
        .columns()
        .iter::<gtk::ColumnViewColumn>()
        .flatten()
        .find(|c| c.is_visible() && c.id().as_deref() == Some(saved.column.as_str()));
    match column {
        Some(c) if saved.descending => view.sort_by_column(Some(&c), gtk::SortType::Descending),
        Some(c) => view.sort_by_column(Some(&c), gtk::SortType::Ascending),
        None => view.sort_by_column(Some(name), gtk::SortType::Ascending),
    }
    let Some(sorter) = view.sorter().and_downcast::<gtk::ColumnViewSorter>() else { return };
    sorter.connect_changed(move |s, _| {
        let Some(s) = s.downcast_ref::<gtk::ColumnViewSorter>() else { return };
        let Some(id) = s.primary_sort_column().and_then(|c| c.id()) else { return };
        let now = Sort {
            column: id.into(),
            descending: s.primary_sort_order() == gtk::SortType::Descending,
        };
        if *saved_sort(&mut crate::config::get(), side) != now {
            crate::config::update(|c| *saved_sort(c, side) = now);
        }
    });
}

/// GTK lets a dragged column shrink to nothing, and its title is not
/// clipped, so it lands under the next column's title and its resize
/// handle sits on top of the neighbor's. Keep room for the title and the
/// sort arrow.
fn keep_title_width(view: &gtk::ColumnView, col: &gtk::ColumnViewColumn) {
    let title = col.title().unwrap_or_default();
    let (text, _) = view.create_pango_layout(Some(&title)).pixel_size();
    let floor = (text + 40).max(56);
    col.connect_fixed_width_notify(move |c| {
        let w = c.fixed_width();
        if w >= 0 && w < floor {
            c.set_fixed_width(floor);
        }
    });
}

/// Show or hide the optional columns as Settings has them.
pub fn apply_column_settings(view: &gtk::ColumnView) {
    let s = crate::config::get();
    let cols = view.columns();
    for i in 0..cols.n_items() {
        let Some(col) = cols.item(i).and_downcast::<gtk::ColumnViewColumn>() else { continue };
        match col.id().as_deref() {
            Some("kind") => col.set_visible(s.show_kind),
            Some("permissions") => col.set_visible(s.show_permissions),
            _ => {}
        }
    }
}
