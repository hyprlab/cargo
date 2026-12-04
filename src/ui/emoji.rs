//! Picking an emoji for a site, without keeping every emoji in memory.
//!
//! GTK's own chooser makes a label for each of its nearly two thousand
//! emoji. With a color emoji font drawn as vectors (Fedora's Noto Color
//! Emoji is COLRv1), cairo keeps every glyph it has measured as a
//! recording, and Pango and cairo keep the font long after the chooser is
//! gone: Hylki measured 190 MB for a chooser that was only built and nearly
//! 600 MB for one shown.
//!
//! This picker is built when it is asked for and destroyed when it closes.
//! Its grid makes cells only for the emoji on screen, each drawn into pixels
//! rather than shown as text, so GTK's renderer never caches emoji glyphs
//! (it would keep their font alive). Its list of emoji is read from GTK's
//! resources while it is open and dropped with it, and once it has closed
//! [`release`] clears the font caches its drawing filled and gives the freed
//! memory back. What stays is the emoji a site uses, drawn into its circle's
//! pixels ([`super::disc`]).
//!
//! Measured 2026-12-03 (debug build): opening adds about 14 MB of heap;
//! after closing, about 7 MB stays the first time (the font machinery's
//! own setup) and nothing more on later opens. Labels in place of drawn
//! cells kept about 18 MB after each close, and no release kept 58 MB.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::i18n::i18n;

/// One emoji from GTK's list.
struct Emoji {
    text: String,
    /// Name and keywords, lowercased, for the search.
    words: String,
    group: u32,
}

/// A cell's size, in points.
const CELL: i32 = 32;

/// The groups shown as tabs, in GTK's order. Group 2 is skin tones and hair
/// styles, parts of other emoji rather than emoji of their own.
const GROUPS: [(u32, &str, &str); 9] = [
    (0, "emoji-people-symbolic", "Smileys"),
    (1, "emoji-body-symbolic", "People"),
    (3, "emoji-nature-symbolic", "Animals and Nature"),
    (4, "emoji-food-symbolic", "Food and Drink"),
    (5, "emoji-travel-symbolic", "Travel and Places"),
    (6, "emoji-activities-symbolic", "Activities"),
    (7, "emoji-objects-symbolic", "Objects"),
    (8, "emoji-symbols-symbolic", "Symbols"),
    (9, "emoji-flags-symbolic", "Flags"),
];

/// GTK's emoji list, `a(aussasasu)`: code points, name, translated name,
/// keywords, translated keywords, group. A light skin tone (U+1F3FB), or a
/// zero in newer lists, marks where a tone may go; with none chosen it is
/// left out, as GTK's chooser does. A zero kept would be a NUL inside the
/// text, which GTK refuses (and the app aborted on).
fn load() -> Vec<Emoji> {
    let Ok(bytes) = gio::resources_lookup_data("/org/gtk/libgtk/emoji/en.data", gio::ResourceLookupFlags::NONE)
    else {
        return Vec::new();
    };
    let ty = glib::VariantTy::new("a(aussasasu)").expect("a valid type");
    let v = glib::Variant::from_bytes_with_type(&bytes, ty);
    let mut out = Vec::with_capacity(v.n_children());
    for item in v.iter() {
        let Some((codes, name, local, keys, local_keys, group)) =
            item.get::<(Vec<u32>, String, String, Vec<String>, Vec<String>, u32)>()
        else {
            continue;
        };
        if group == 2 {
            continue;
        }
        let text: String = codes
            .iter()
            .filter(|c| **c != 0x1F3FB && **c != 0)
            .filter_map(|c| char::from_u32(*c))
            .collect();
        if text.is_empty() || text.contains('\0') {
            continue;
        }
        let words = format!("{name} {local} {} {}", keys.join(" "), local_keys.join(" ")).to_lowercase();
        out.push(Emoji { text, words, group });
    }
    out
}

/// Ask for an emoji. `picked` gets it when one is chosen.
pub fn pick(parent: &impl IsA<gtk::Widget>, picked: impl Fn(String) + 'static) {
    let all = Rc::new(load());
    let dialog = adw::Dialog::new();
    dialog.set_title(&i18n("Choose an Emoji"));
    dialog.set_content_width(420);
    dialog.set_content_height(460);
    let header = adw::HeaderBar::new();
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&i18n("Search emoji")));
    search.set_hexpand(true);
    search.set_margin_start(12);
    search.set_margin_end(12);
    search.set_margin_top(6);
    search.set_margin_bottom(6);
    let tabs = adw::ToggleGroup::new();
    tabs.add_css_class("flat");
    tabs.set_halign(gtk::Align::Center);
    tabs.set_margin_bottom(6);
    for (group, icon, name) in GROUPS {
        let t = adw::Toggle::new();
        t.set_name(Some(&group.to_string()));
        t.set_icon_name(Some(icon));
        t.set_tooltip(&i18n(name));
        tabs.add(t);
    }
    tabs.set_active_name(Some("0"));

    let shown = gtk::StringList::new(&[]);
    // Each cell is an emoji drawn into pixels (see `disc::glyph_texture`),
    // not a label: GTK's renderer keeps the glyphs it draws, and the font
    // with them, well after the picker is gone. These go with the dialog.
    let drawn: Rc<RefCell<std::collections::HashMap<String, gtk::gdk::Texture>>> = Rc::default();
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let img = gtk::Image::new();
            img.set_pixel_size(CELL);
            img.add_css_class("emoji-cell");
            item.set_child(Some(&img));
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let text = item
            .item()
            .and_downcast::<gtk::StringObject>()
            .map(|s| s.string().to_string())
            .unwrap_or_default();
        let Some(img) = item.child().and_downcast::<gtk::Image>() else { return };
        let texture = drawn
            .borrow_mut()
            .entry(text.clone())
            .or_insert_with(|| super::disc::glyph_texture(&text, CELL))
            .clone();
        img.set_paintable(Some(&texture));
        img.update_property(&[gtk::accessible::Property::Label(&text)]);
    });
    let selection = gtk::NoSelection::new(Some(shown.clone()));
    // A grid makes cells for the rows on screen and reuses them as it
    // scrolls: a few dozen glyphs are measured, not the whole list.
    let grid = gtk::GridView::new(Some(selection), Some(factory));
    grid.set_max_columns(8);
    grid.set_min_columns(6);
    grid.set_single_click_activate(true);
    grid.add_css_class("emoji-grid");
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&grid));
    let empty = adw::StatusPage::new();
    empty.set_icon_name(Some("system-search-symbolic"));
    empty.set_title(&i18n("No Results"));
    empty.add_css_class("compact");
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("grid"));
    stack.add_named(&empty, Some("empty"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&search);
    content.append(&tabs);
    content.append(&stack);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&content));
    dialog.set_child(Some(&view));

    // Fill the grid: the search over every group, or the tab's group.
    let refill = {
        let (all, shown, tabs, search, stack) = (all.clone(), shown.clone(), tabs.downgrade(), search.downgrade(), stack.clone());
        move || {
            let (Some(tabs), Some(search)) = (tabs.upgrade(), search.upgrade()) else { return };
            let needle = search.text().trim().to_lowercase();
            let group: u32 = tabs.active_name().and_then(|n| n.parse().ok()).unwrap_or(0);
            let items: Vec<&str> = all
                .iter()
                .filter(|e| if needle.is_empty() { e.group == group } else { e.words.contains(&needle) })
                .map(|e| e.text.as_str())
                .collect();
            shown.splice(0, shown.n_items(), &items);
            tabs.set_sensitive(needle.is_empty());
            stack.set_visible_child_name(if items.is_empty() { "empty" } else { "grid" });
        }
    };
    refill();
    let r = Rc::new(refill);
    let r2 = r.clone();
    tabs.connect_active_name_notify(move |_| r2());
    let r3 = r.clone();
    search.connect_search_changed(move |_| r3());

    let picked = Rc::new(picked);
    let d = dialog.downgrade();
    grid.connect_activate(move |g, pos| {
        let text = g
            .model()
            .and_then(|m| m.item(pos))
            .and_downcast::<gtk::StringObject>()
            .map(|s| s.string().to_string());
        if let Some(text) = text {
            picked(text);
        }
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    // The list, the grid and its cells go with the dialog; then the fonts.
    let hold = RefCell::new(Some(r));
    dialog.connect_closed(move |_| {
        hold.borrow_mut().take();
        // Once now for Pango's and cairo's caches, and again after GTK's
        // renderer has dropped the glyphs it cached for the picker (it
        // checks every few seconds): the fonts those glyphs held only become
        // unused, and cairo's to free, then.
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), release);
        // GTK's renderer only sweeps its glyph cache while it draws: a
        // window left alone would keep the picker's glyphs, and with them
        // their fonts. A redraw or two lets it sweep.
        for secs in [6u64, 12, 18] {
            glib::timeout_add_local_once(std::time::Duration::from_secs(secs), || {
                let windows = gtk::Window::toplevels();
                for i in 0..windows.n_items() {
                    if let Some(w) = windows.item(i).and_downcast::<gtk::Widget>() {
                        w.queue_draw();
                    }
                }
            });
        }
        glib::timeout_add_local_once(std::time::Duration::from_secs(20), release);
    });
    dialog.present(Some(parent));
    search.grab_focus();
}

/// cairo keeps this many fonts nobody uses any more
/// (CAIRO_SCALED_FONT_MAX_HOLDOVERS is 256); passing more than that through
/// pushes the emoji fonts off the list, and they are freed.
const PUSH_THROUGH: usize = 300;

/// Let go of what drawing emoji left behind: Pango's font cache, cairo's
/// unused fonts with their glyph recordings, and the freed memory itself.
pub fn release() {
    let started = std::time::Instant::now();
    clear_pango_cache();
    if let (Ok(face), Ok(options)) = (
        gtk::cairo::FontFace::toy_create("sans-serif", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal),
        gtk::cairo::FontOptions::new(),
    ) {
        let ctm = gtk::cairo::Matrix::identity();
        for i in 0..PUSH_THROUGH {
            // A different size each time: cairo hands back the same font
            // for the same size, which would push nothing off.
            let size = 1.0 + i as f64 / 64.0;
            let m = gtk::cairo::Matrix::new(size, 0.0, 0.0, size, 0.0, 0.0);
            let _ = gtk::cairo::ScaledFont::new(&face, &m, &ctm, &options);
        }
    }
    // SAFETY: malloc_trim only hands free pages back to the system.
    unsafe {
        libc::malloc_trim(0);
    }
    tracing::debug!("emoji: fonts released in {:?}", started.elapsed());
}

/// `pango_fc_font_map_cache_clear` on the font map GTK draws with. It lives
/// in libpangoft2, which GTK has loaded but the app does not link, so it is
/// looked up rather than declared.
fn clear_pango_cache() {
    use gtk::glib::translate::ToGlibPtr;
    type GetType = unsafe extern "C" fn() -> glib::ffi::GType;
    type CacheClear = unsafe extern "C" fn(*mut gtk::pango::ffi::PangoFontMap);
    // SAFETY: dlsym with RTLD_DEFAULT only looks a name up; each pointer
    // found is called with the signature pango.h gives it, and only on a
    // font map that is a PangoFcFontMap.
    unsafe {
        let get_type = libc::dlsym(libc::RTLD_DEFAULT, c"pango_fc_font_map_get_type".as_ptr());
        let clear = libc::dlsym(libc::RTLD_DEFAULT, c"pango_fc_font_map_cache_clear".as_ptr());
        if get_type.is_null() || clear.is_null() {
            return;
        }
        let get_type: GetType = std::mem::transmute(get_type);
        let clear: CacheClear = std::mem::transmute(clear);
        let map = pangocairo::FontMap::default();
        let ptr: *mut gtk::pango::ffi::PangoFontMap = map.to_glib_none().0;
        if glib::gobject_ffi::g_type_check_instance_is_a(ptr as *mut _, get_type()) != 0 {
            clear(ptr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every emoji's text can go to GTK: no NUL inside, none empty.
    #[test]
    fn texts_are_whole() {
        if gtk::init().is_err() {
            return; // No display: GTK's resources are not there to read.
        }
        let all = load();
        assert!(!all.is_empty(), "the emoji list loads");
        for e in &all {
            assert!(!e.text.is_empty() && !e.text.contains('\0'), "{:?}", e.words);
        }
    }
}
