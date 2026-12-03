//! The small dialogs the panes open: a name to give, a deletion to
//! confirm, a file's details and permissions.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::{i18n, i18n_f};
use crate::remote::Entry;
use crate::ui::{format_date, format_mode, format_size, kind_name};

fn parent() -> gtk::Widget {
    crate::ui::active_window()
        .map(|w| w.upcast())
        .unwrap_or_else(|| gtk::Box::new(gtk::Orientation::Vertical, 0).upcast())
}

/// Ask for a file or folder name. None when cancelled.
pub async fn ask_name(heading: &str, initial: &str, accept: &str, taken: &[String]) -> Option<String> {
    let dialog = adw::AlertDialog::new(Some(heading), None);
    dialog.add_responses(&[("cancel", &i18n("Cancel")), ("ok", accept)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let row = adw::EntryRow::new();
    row.set_title(&i18n("Name"));
    row.set_text(initial);
    row.set_activates_default(true);
    list.append(&row);
    let note = gtk::Label::new(None);
    note.add_css_class("caption");
    note.add_css_class("error");
    note.set_xalign(0.0);
    note.set_margin_top(6);
    note.set_visible(false);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&list);
    content.append(&note);
    dialog.set_extra_child(Some(&content));
    let taken: Vec<String> = taken.to_vec();
    let check = {
        let (dialog, note) = (dialog.clone(), note.clone());
        move |text: &str| {
            let text = text.trim();
            let problem = if text.is_empty() || text == "." || text == ".." {
                Some(String::new())
            } else if text.contains('/') {
                Some(i18n("A name cannot contain “/”."))
            } else if taken.iter().any(|t| t == text) {
                Some(i18n("An item with that name already exists."))
            } else {
                None
            };
            dialog.set_response_enabled("ok", problem.is_none());
            note.set_visible(problem.as_ref().is_some_and(|p| !p.is_empty()));
            note.set_text(problem.as_deref().unwrap_or(""));
        }
    };
    check(initial);
    row.connect_changed(move |r| check(&r.text()));
    // The name without its extension selected, as Files does.
    let r = row.clone();
    let stem = initial.rfind('.').filter(|i| *i > 0).unwrap_or(initial.len());
    glib::idle_add_local_once(move || {
        r.grab_focus();
        r.select_region(0, stem as i32);
    });
    let response = dialog.clone().choose_future(&parent()).await;
    (response == "ok").then(|| row.text().trim().to_string())
}

/// Ask before doing something that cannot be undone.
pub async fn confirm(heading: &str, body: &str, accept: &str, destructive: bool) -> bool {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", &i18n("Cancel")), ("ok", accept)]);
    dialog.set_response_appearance(
        "ok",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose_future(&parent()).await == "ok"
}

/// Tell the user something went wrong, with a single button to close.
pub fn alert(heading: &str, body: &str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("close", &i18n("Close"));
    dialog.present(Some(&parent()));
}

fn detail_row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_title(title);
    row.set_subtitle(value);
    row.add_css_class("property");
    row.set_subtitle_selectable(true);
    row
}

/// A file's details, and its permissions to change where the server
/// allows. The new mode when the user applied a change.
pub async fn info(e: &Entry, path: &str, remote: bool, can_chmod: bool) -> Option<u32> {
    let dialog = adw::AlertDialog::new(Some(&e.name), None);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let details = gtk::ListBox::new();
    details.add_css_class("boxed-list");
    details.set_selection_mode(gtk::SelectionMode::None);
    details.append(&detail_row(&i18n("Kind"), &kind_name(e)));
    if !e.is_dir {
        if let Some(size) = e.size {
            details.append(&detail_row(
                &i18n("Size"),
                &i18n_f("{size} ({bytes} bytes)", &[("size", &format_size(size)), ("bytes", &size.to_string())]),
            ));
        }
    }
    details.append(&detail_row(&i18n("Location"), path));
    if e.modified.is_some() {
        details.append(&detail_row(
            &i18n("Modified"),
            &format_date(e.modified, crate::config::DateStyle::Full),
        ));
    }
    if let Some(target) = &e.link_target {
        details.append(&detail_row(&i18n("Link To"), target));
    }
    let owner = match (&e.owner, &e.group) {
        (Some(o), Some(g)) => Some(format!("{o}:{g}")),
        (Some(o), None) => Some(o.clone()),
        _ => None,
    };
    if let Some(o) = owner {
        details.append(&detail_row(&i18n("Owner"), &o));
    }
    content.append(&details);

    let mode = Rc::new(Cell::new(e.permissions.unwrap_or(0)));
    let original = e.permissions;
    if let Some(m) = original {
        let grid = gtk::Grid::new();
        grid.set_column_spacing(18);
        grid.set_row_spacing(6);
        grid.set_halign(gtk::Align::Center);
        for (i, h) in [i18n("Read"), i18n("Write"), i18n("Run")].iter().enumerate() {
            let l = gtk::Label::new(Some(h));
            l.add_css_class("caption-heading");
            grid.attach(&l, i as i32 + 1, 0, 1, 1);
        }
        let octal = gtk::Label::new(Some(&format!("{:03o}  {}", m & 0o777, format_mode(Some(m), e.is_dir))));
        octal.add_css_class("monospace");
        octal.add_css_class("dim-label");
        let mut checks = Vec::new();
        for (r, who) in [i18n("Owner"), i18n("Group"), i18n("Others")].iter().enumerate() {
            let l = gtk::Label::new(Some(who));
            l.set_xalign(0.0);
            grid.attach(&l, 0, r as i32 + 1, 1, 1);
            for c in 0..3 {
                let bit = 1u32 << ((2 - r) * 3 + (2 - c));
                let check = gtk::CheckButton::new();
                check.set_halign(gtk::Align::Center);
                check.set_active(m & bit != 0);
                check.set_sensitive(can_chmod);
                let (mode, octal, is_dir) = (mode.clone(), octal.clone(), e.is_dir);
                check.connect_toggled(move |c| {
                    let v = if c.is_active() { mode.get() | bit } else { mode.get() & !bit };
                    mode.set(v);
                    octal.set_text(&format!("{:03o}  {}", v & 0o777, format_mode(Some(v), is_dir)));
                });
                grid.attach(&check, c as i32 + 1, r as i32 + 1, 1, 1);
                checks.push(check);
            }
        }
        let title = gtk::Label::new(Some(&i18n("Permissions")));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        content.append(&title);
        content.append(&grid);
        content.append(&octal);
        if !can_chmod {
            let note = gtk::Label::new(Some(&if remote {
                i18n("This server does not support changing permissions.")
            } else {
                i18n("Permissions cannot be changed here.")
            }));
            note.add_css_class("caption");
            note.add_css_class("dim-label");
            note.set_wrap(true);
            content.append(&note);
        }
    }
    dialog.set_extra_child(Some(&content));
    if can_chmod && original.is_some() {
        dialog.add_responses(&[("close", &i18n("Close")), ("apply", &i18n("Apply"))]);
        dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);
    } else {
        dialog.add_response("close", &i18n("Close"));
    }
    dialog.set_close_response("close");
    let r = dialog.choose_future(&parent()).await;
    (r == "apply" && Some(mode.get()) != original).then(|| mode.get())
}
