//! The About window, laid out as Hylki's: the app's icon and name, a
//! version chip and a line about it; Release Notes and Credits as pages
//! that slide in; the project's links; the copyright.

mod notes;

use adw::prelude::*;

use crate::i18n::i18n;

const WEBSITE: &str = "https://cargo.hyprlab.co";
const SOURCE: &str = "https://github.com/hyprlab/cargo";
const ISSUES: &str = "https://github.com/hyprlab/cargo/issues";

/// The people thanked in Credits, from the repository's files, read in at
/// build time: one person per line, `Display Name <github-handle>`, with a
/// translator's languages after a dash. What each did is in docs/CREDITS.md.
const CONTRIBUTORS: &str = include_str!("../../data/CONTRIBUTORS");
const TRANSLATORS: &str = include_str!("../../data/TRANSLATORS");

/// (name, handle, note) rows; a line that does not parse costs that row.
fn credits(file: &'static str) -> Vec<(&'static str, &'static str, &'static str)> {
    file.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (name, rest) = l.split_once('<')?;
            let (handle, note) = rest.split_once('>')?;
            Some((name.trim(), handle.trim(), note.trim().trim_start_matches('-').trim()))
        })
        .collect()
}

/// Open a link through the desktop (the portal in Flatpak).
fn open(from: &impl IsA<gtk::Widget>, url: &str) {
    let parent = from.root().and_downcast::<gtk::Window>();
    gtk::UriLauncher::new(url).launch(parent.as_ref(), gtk::gio::Cancellable::NONE, |r| {
        if let Err(e) = r {
            tracing::warn!("open link: {e}");
        }
    });
}

fn heading(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("heading");
    l.set_halign(gtk::Align::Start);
    l.set_margin_top(20);
    l.set_margin_bottom(6);
    l
}

fn boxed_list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    list
}

/// A row opening `url`, shown as its tooltip.
fn link_row(title: &str, url: &'static str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).activatable(true).build();
    row.set_tooltip_text(Some(url));
    row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    row.connect_activated(move |r| open(r, url));
    row
}

/// A row sliding in the sub-page `tag`.
fn page_row(title: &str, subtitle: Option<&str>, nav: &adw::NavigationView, tag: &'static str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).activatable(true).build();
    if let Some(s) = subtitle {
        row.set_subtitle(s);
    }
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let nav = nav.clone();
    row.connect_activated(move |_| nav.push_by_tag(tag));
    row
}

/// The icon and name, the version chip and the one-line description.
fn identity(page: &gtk::Box) {
    let icon = gtk::Image::from_icon_name(crate::APP_ID);
    icon.set_pixel_size(128);
    icon.set_halign(gtk::Align::Center);
    page.append(&icon);
    let name = gtk::Label::new(Some(crate::APP_NAME));
    name.add_css_class("title-1");
    name.set_margin_top(12);
    page.append(&name);
    let version = gtk::Label::new(Some(env!("CARGO_PKG_VERSION")));
    version.add_css_class("about-version-chip");
    version.set_halign(gtk::Align::Center);
    version.set_margin_top(8);
    page.append(&version);
    let desc = gtk::Label::new(Some(&i18n("A GNOME-native file transfer client")));
    desc.set_wrap(true);
    desc.set_justify(gtk::Justification::Center);
    desc.add_css_class("dim-label");
    desc.set_margin_top(12);
    page.append(&desc);
}

fn links(page: &gtk::Box) {
    page.append(&heading(&i18n("Project")));
    let list = boxed_list();
    list.append(&link_row(&i18n("Website"), WEBSITE));
    list.append(&link_row(&i18n("Issues and Feature Requests"), ISSUES));
    list.append(&link_row("Discord", "https://discord.gg/YfEJ4b6PFW"));
    list.append(&link_row("hyprlab@proton.me", "mailto:hyprlab@proton.me"));
    list.append(&link_row(&i18n("Source Code"), SOURCE));
    list.append(&link_row(&i18n("License (GNU AGPL v3)"), "https://www.gnu.org/licenses/agpl-3.0.html"));
    let coffee = link_row(&i18n("Buy Me a Coffee"), "https://buymeacoffee.com/hyprlab");
    let cup = gtk::Label::new(Some("☕"));
    cup.add_css_class("about-coffee");
    coffee.add_prefix(&cup);
    list.append(&coffee);
    page.append(&list);
}

/// One list of people, each row opening their GitHub profile; "None yet"
/// while it is empty.
fn people(rows: Vec<(&'static str, &'static str, &'static str)>) -> gtk::ListBox {
    let list = boxed_list();
    if rows.is_empty() {
        let row = adw::ActionRow::builder().title(i18n("None yet")).build();
        row.add_css_class("dim-label");
        list.append(&row);
    }
    for (name, handle, note) in rows {
        let subtitle = if note.is_empty() { format!("@{handle}") } else { format!("{note} · @{handle}") };
        let row = adw::ActionRow::builder().title(name).subtitle(subtitle).activatable(true).build();
        let url = format!("https://github.com/{handle}");
        row.set_tooltip_text(Some(&url));
        row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        row.connect_activated(move |r| open(r, &url));
        list.append(&row);
    }
    list
}

fn credits_page() -> adw::NavigationPage {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.set_margin_bottom(24);
    let h = heading(&i18n("Special thanks to these contributors"));
    h.set_margin_top(6);
    page.append(&h);
    page.append(&people(credits(CONTRIBUTORS)));
    page.append(&heading(&i18n("Translated by")));
    page.append(&people(credits(TRANSLATORS)));
    let clamp = adw::Clamp::builder().maximum_size(420).child(&page).build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroller));
    adw::NavigationPage::builder()
        .title(i18n("Credits").as_str())
        .tag("credits")
        .child(&view)
        .build()
}

pub fn open_window(parent: &gtk::Window) {
    let title = format!("{} {}", i18n("About"), crate::APP_NAME);
    let win = adw::Window::builder()
        .transient_for(parent)
        .modal(false)
        .title(title.as_str())
        .default_width(460)
        .build();
    let nav = adw::NavigationView::new();

    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // The page runs up under the flat header bar (see below): only the
    // close button sits beside the icon, not a bar's height above it.
    page.set_margin_top(22);
    page.set_margin_bottom(12);
    identity(&page);
    let info = boxed_list();
    info.set_margin_top(20);
    let what = crate::i18n::i18n_f("What's new in {version}", &[("version", env!("CARGO_PKG_VERSION"))]);
    info.append(&page_row(&i18n("Release Notes"), Some(&what), &nav, "notes"));
    // Credits only once there is somebody to thank.
    let has_credits = !credits(CONTRIBUTORS).is_empty() || !credits(TRANSLATORS).is_empty();
    if has_credits {
        info.append(&page_row(&i18n("Credits"), None, &nav, "credits"));
    }
    page.append(&info);
    links(&page);
    let footer = gtk::Label::new(Some(&i18n("© 2026 Hyprlab")));
    footer.add_css_class("dim-label");
    footer.add_css_class("caption");
    footer.set_margin_top(20);
    page.append(&footer);

    let clamp = adw::Clamp::builder().maximum_size(420).child(&page).build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();
    let header = adw::HeaderBar::new();
    header.add_css_class("flat");
    header.set_show_title(false);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_extend_content_to_top_edge(true);
    view.set_content(Some(&scroller));
    nav.add(&adw::NavigationPage::builder().title(title.as_str()).tag("main").child(&view).build());
    nav.add(&notes::page());
    if has_credits {
        nav.add(&credits_page());
    }
    win.set_content(Some(&nav));

    // Tall enough for the whole page without a scroll bar, but never past
    // the screen, where the page scrolls after all.
    let h = clamp.measure(gtk::Orientation::Vertical, 460).1;
    let screen = parent
        .surface()
        .and_then(|s| s.display().monitor_at_surface(&s))
        .map_or(i32::MAX, |m| m.geometry().height() - 48);
    win.set_default_size(460, h.min(screen));
    let esc = gtk::ShortcutController::new();
    esc.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::CallbackAction::new(|w, _| {
            if let Some(w) = w.downcast_ref::<gtk::Window>() {
                w.close();
            }
            gtk::glib::Propagation::Stop
        })),
    ));
    win.add_controller(esc);
    win.present();
    // Screenshot hook (see ui::showcase): open on a sub-page.
    if let Ok(tag) = std::env::var("CARGO_FTP_SHOWCASE_PAGE") {
        nav.push_by_tag(&tag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_files_parse() {
        for file in [CONTRIBUTORS, TRANSLATORS] {
            let lines = file.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).count();
            assert_eq!(credits(file).len(), lines, "every non-comment line must parse");
        }
    }
}
