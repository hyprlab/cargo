//! The release notes page: this release's section of docs/RELEASE_NOTES.md,
//! rendered from its Markdown into labels.

use adw::prelude::*;

use crate::i18n::i18n;

const RELEASE_NOTES_URL: &str = "https://github.com/hyprlab/cargo/blob/main/docs/RELEASE_NOTES.md";

/// This release's section, headed by the version.
pub fn current() -> String {
    let md = include_str!("../../../docs/RELEASE_NOTES.md");
    let version = env!("CARGO_PKG_VERSION");
    let head = format!("## What's new in {version}");
    let mut out = String::new();
    let mut on = false;
    for line in md.lines() {
        if line.starts_with("## ") {
            if on {
                break;
            }
            on = line == head;
            if on {
                out.push_str(&format!("## {version}\n"));
            }
            continue;
        }
        if on {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The "Release Notes" sub-page, with the whole history a button away.
pub fn page() -> adw::NavigationPage {
    let column = md_column(&current());
    column.set_margin_top(18);
    column.set_margin_bottom(24);
    column.set_margin_start(18);
    column.set_margin_end(18);
    let button = gtk::Button::with_label(&i18n("Full Release Notes on GitHub"));
    button.add_css_class("pill");
    button.add_css_class("suggested-action");
    button.set_halign(gtk::Align::Center);
    button.set_margin_top(18);
    button.connect_clicked(|b| super::open(b, RELEASE_NOTES_URL));
    column.append(&button);
    let clamp = adw::Clamp::builder().maximum_size(460).child(&column).build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroller));
    adw::NavigationPage::builder()
        .title(i18n("Release Notes").as_str())
        .tag("notes")
        .child(&view)
        .build()
}

/// Markdown as a column of widgets: a bullet has its own column so wrapped
/// lines align under the text, and each heading carries its own spacing.
fn md_column(md: &str) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let mut first = true;
    let mut para: Option<String> = None;
    let flush = |para: &mut Option<String>, column: &gtk::Box, first: &mut bool| {
        if let Some(text) = para.take() {
            let l = md_label(&text, &[]);
            l.set_margin_top(if *first { 0 } else { 8 });
            column.append(&l);
            *first = false;
        }
    };
    for raw in md.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut para, &column, &mut first);
        } else if let Some(rest) = line.strip_prefix("## ") {
            flush(&mut para, &column, &mut first);
            let l = md_label(rest, &["title-4"]);
            l.set_margin_top(if first { 0 } else { 22 });
            l.set_margin_bottom(2);
            column.append(&l);
            first = false;
        } else if let Some(rest) = line.strip_prefix("### ") {
            flush(&mut para, &column, &mut first);
            let l = md_label(rest.trim_end_matches(':'), &["heading"]);
            l.set_margin_top(if first { 0 } else { 14 });
            column.append(&l);
            first = false;
        } else if let Some(rest) = line.strip_prefix("- ") {
            flush(&mut para, &column, &mut first);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.set_margin_top(6);
            let bullet = gtk::Label::new(Some("\u{2022}"));
            bullet.set_valign(gtk::Align::Start);
            bullet.add_css_class("dim-label");
            row.append(&bullet);
            let l = md_label(rest, &[]);
            l.set_hexpand(true);
            row.append(&l);
            column.append(&row);
            first = false;
        } else {
            match &mut para {
                Some(p) => {
                    p.push(' ');
                    p.push_str(line);
                }
                None => para = Some(line.to_string()),
            }
        }
    }
    flush(&mut para, &column, &mut first);
    column
}

fn md_label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_markup(&md_inline(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_halign(gtk::Align::Start);
    for c in classes {
        label.add_css_class(c);
    }
    label.connect_activate_link(|l, uri| {
        super::open(l, uri);
        gtk::glib::Propagation::Stop
    });
    label
}

/// Inline Markdown to Pango markup: `**bold**`, `*italic*`, `` `code` ``
/// and `[text](url)`. Everything else is escaped; an unclosed marker stays
/// the character it is.
fn md_inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let joined = |from: usize, to: usize| -> String { chars[from..to].iter().collect() };
    let find = |from: usize, needle: &[char]| -> Option<usize> {
        if needle.len() > chars.len() {
            return None;
        }
        (from..=chars.len() - needle.len()).find(|&i| chars[i..i + needle.len()] == *needle)
    };
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(end) = find(i + 1, &['`']) {
                out.push_str("<tt>");
                out.push_str(&gtk::glib::markup_escape_text(&joined(i + 1, end)));
                out.push_str("</tt>");
                i = end + 1;
                continue;
            }
        } else if chars[i..].starts_with(&['*', '*']) {
            if let Some(end) = find(i + 2, &['*', '*']) {
                out.push_str(&format!("<b>{}</b>", md_inline(&joined(i + 2, end))));
                i = end + 2;
                continue;
            }
        } else if chars[i] == '*' {
            if let Some(end) = find(i + 1, &['*']) {
                out.push_str(&format!("<i>{}</i>", md_inline(&joined(i + 1, end))));
                i = end + 1;
                continue;
            }
        } else if chars[i] == '[' {
            if let Some(close) = find(i + 1, &[']']) {
                if chars.get(close + 1) == Some(&'(') {
                    if let Some(paren) = find(close + 2, &[')']) {
                        out.push_str(&format!(
                            "<a href=\"{}\">{}</a>",
                            gtk::glib::markup_escape_text(&joined(close + 2, paren)),
                            md_inline(&joined(i + 1, close)),
                        ));
                        i = paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push_str(&gtk::glib::markup_escape_text(&chars[i].to_string()));
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_release_has_notes() {
        assert!(current().lines().any(|l| l.starts_with("- ")), "docs/RELEASE_NOTES.md lacks this version");
    }

    #[test]
    fn inline_markdown() {
        assert_eq!(md_inline("**b** *i* `c`"), "<b>b</b> <i>i</i> <tt>c</tt>");
        assert_eq!(md_inline("[x](https://a.b)"), "<a href=\"https://a.b\">x</a>");
        assert_eq!(md_inline("a < b & 2 * 3"), "a &lt; b &amp; 2 * 3");
    }
}
