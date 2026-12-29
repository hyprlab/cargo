//! The window and everything in it.

pub mod about;
pub mod dialogs;
pub mod disc;
pub mod drawer;
pub mod edit;
pub mod editor;
pub mod menu;
pub mod emoji;
pub mod fractional_edges;
pub mod pane;
pub mod prefs;
pub mod preview;
pub mod prompts;
pub mod quick_connect;
pub mod rail;
pub mod showcase;
pub mod statusbar;
pub mod sync_dialog;
pub mod updates;
pub mod window;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::config::DateStyle;
use crate::i18n::i18n;
use crate::remote::Entry;

/// "1.2 MB", the way the rest of GNOME writes sizes.
pub fn format_size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// A file's date for the list.
pub fn format_date(secs: Option<i64>, style: DateStyle) -> String {
    let Some(secs) = secs else {
        return String::new();
    };
    let Ok(dt) = glib::DateTime::from_unix_local(secs) else {
        return String::new();
    };
    let fmt = match style {
        DateStyle::Full => "%x %R",
        DateStyle::Relative => {
            let now = glib::DateTime::now_local().ok();
            let same = |days: i32| {
                now.as_ref()
                    .and_then(|n| n.add_days(-days).ok())
                    .is_some_and(|n| n.ymd() == dt.ymd())
            };
            if same(0) {
                return dt.format("%R").map(|s| s.to_string()).unwrap_or_default();
            }
            if same(1) {
                return format!(
                    "{}, {}",
                    i18n("Yesterday"),
                    dt.format("%R").map(|s| s.to_string()).unwrap_or_default()
                );
            }
            if now.as_ref().is_some_and(|n| n.year() == dt.year()) {
                "%e %b, %R"
            } else {
                "%e %b %Y"
            }
        }
    };
    dt.format(fmt)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// "rwxr-xr-x" for a mode.
pub fn format_mode(mode: Option<u32>, is_dir: bool) -> String {
    let Some(m) = mode else {
        return String::new();
    };
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (m >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

/// The content type a file name suggests.
pub fn content_type(e: &Entry) -> String {
    if e.is_dir {
        return "inode/directory".into();
    }
    guess_from_name(&e.name)
}

/// GLib's guess from the name alone. The safe wrapper always passes a buffer,
/// and GLib takes an empty one for an empty file whatever the name says: only
/// a null buffer means the contents are unknown.
fn guess_from_name(name: &str) -> String {
    use gtk::glib::translate::{from_glib_full, ToGlibPtr};
    let path = std::path::Path::new(name);
    // SAFETY: the path outlives the call, a null buffer of size 0 and a null
    // result_uncertain are allowed, and the returned string is ours to free.
    let guess: gtk::glib::GString = unsafe {
        from_glib_full(gio::ffi::g_content_type_guess(
            path.to_glib_none().0,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        ))
    };
    guess.to_string()
}

/// The icon for an entry in the list.
pub fn entry_icon(e: &Entry) -> gio::Icon {
    if e.is_dir {
        return gio::ThemedIcon::from_names(&["folder", "folder-symbolic"]).upcast();
    }
    gio::content_type_get_icon(&content_type(e))
}

/// "Folder", "PNG image", ...
pub fn kind_name(e: &Entry) -> String {
    if e.is_dir {
        return i18n("Folder");
    }
    gio::content_type_get_description(&content_type(e)).to_string()
}

/// An icon button with a tooltip.
pub fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.add_css_class("flat");
    b
}

/// The window the app is showing, for dialogs opened from anywhere.
pub fn active_window() -> Option<gtk::Window> {
    gio::Application::default()
        .and_downcast::<gtk::Application>()
        .and_then(|a| a.active_window())
}

/// Put a paned's divider at `at` in its first layout. The paned announces
/// its limits once it knows its size and before it places its children, so
/// no frame shows GTK's own split. An idle callback is no substitute: on a
/// slow start it runs before there is a size, or seconds too late.
pub fn first_split(paned: &gtk::Paned, at: impl Fn(&gtk::Paned) -> i32 + 'static) {
    let done = std::cell::Cell::new(false);
    paned.connect_max_position_notify(move |p| {
        if !done.get() && p.width() > 0 && p.height() > 0 {
            done.set(true);
            p.set_position(at(p).min(p.max_position()).max(p.min_position()));
        }
    });
}

/// An entry row for a form, its text already set.
pub fn entry_row(title: &str, text: &str) -> adw::EntryRow {
    let r = adw::EntryRow::new();
    r.set_title(title);
    r.set_text(text);
    r
}

/// A switch row.
pub fn switch_row(title: &str, subtitle: &str, active: bool) -> adw::SwitchRow {
    let r = adw::SwitchRow::new();
    r.set_title(title);
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    r.set_active(active);
    r
}

/// A combo row of plain strings.
pub fn combo_row(title: &str, subtitle: &str, options: &[String], selected: u32) -> adw::ComboRow {
    let r = adw::ComboRow::new();
    r.set_title(title);
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    let refs: Vec<&str> = options.iter().map(String::as_str).collect();
    r.set_model(Some(&gtk::StringList::new(&refs)));
    r.set_selected(selected);
    r
}

#[cfg(test)]
mod tests {
    use super::{format_mode, guess_from_name};

    #[test]
    fn modes() {
        assert_eq!(format_mode(Some(0o755), true), "drwxr-xr-x");
        assert_eq!(format_mode(Some(0o640), false), "-rw-r-----");
        assert_eq!(format_mode(None, false), "");
    }

    #[test]
    fn types_come_from_the_name() {
        assert_eq!(guess_from_name("Screenshot 12-47-17.png"), "image/png");
        assert_ne!(guess_from_name("no-extension"), "application/x-zerosize");
    }
}
