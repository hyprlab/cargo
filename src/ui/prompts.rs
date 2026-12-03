//! Questions the network side puts to the user: a server key or a
//! certificate to trust, a password, a file already there. One is shown at
//! a time; the rest wait their turn.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use adw::prelude::*;
use gtk::glib;

use crate::config::ConflictPolicy;
use crate::i18n::{i18n, i18n_f};
use crate::runtime::Prompt;
use crate::ui::{format_date, format_size};

thread_local! {
    static QUEUE: RefCell<VecDeque<Prompt>> = const { RefCell::new(VecDeque::new()) };
    static SHOWING: Cell<bool> = const { Cell::new(false) };
}

/// Show `p` now, or when the one on screen is answered.
pub fn ask(p: Prompt) {
    QUEUE.with(|q| q.borrow_mut().push_back(p));
    next();
}

fn next() {
    if SHOWING.with(Cell::get) {
        return;
    }
    let Some(p) = QUEUE.with(|q| q.borrow_mut().pop_front()) else { return };
    SHOWING.with(|s| s.set(true));
    glib::spawn_future_local(async move {
        show(p).await;
        SHOWING.with(|s| s.set(false));
        next();
    });
}

fn parent() -> gtk::Widget {
    crate::ui::active_window()
        .map(|w| w.upcast())
        .unwrap_or_else(|| gtk::Box::new(gtk::Orientation::Vertical, 0).upcast())
}

fn mono(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("monospace");
    l.add_css_class("fingerprint");
    // Not selectable: a selectable label takes the dialog's first focus and
    // shows the fingerprint selected, which reads as something to act on.
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::Char);
    l.set_justify(gtk::Justification::Center);
    l
}

async fn show(p: Prompt) {
    match p {
        Prompt::HostKey { host, port, algorithm, fingerprint, changed, reply } => {
            let place = if port == 22 { host.clone() } else { format!("{host}:{port}") };
            let (heading, body) = if changed {
                (
                    i18n("Server Key Changed"),
                    i18n_f(
                        "The key {place} presented is not the one it had before. The server may have been reinstalled, or someone may be intercepting the connection. Only trust the new key if the server's administrator confirms it.",
                        &[("place", &place)],
                    ),
                )
            } else {
                (
                    i18n("Unknown Server"),
                    i18n_f(
                        "This is the first connection to {place}. Check that the key fingerprint below matches the server's before trusting it.",
                        &[("place", &place)],
                    ),
                )
            };
            let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let alg = gtk::Label::new(Some(&algorithm));
            alg.add_css_class("dim-label");
            alg.add_css_class("caption");
            content.append(&alg);
            content.append(&mono(&fingerprint));
            dialog.set_extra_child(Some(&content));
            dialog.add_responses(&[
                ("cancel", &i18n("Cancel")),
                ("trust", &if changed { i18n("Trust New Key") } else { i18n("Trust and Connect") }),
            ]);
            dialog.set_response_appearance(
                "trust",
                if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested },
            );
            dialog.set_default_response(Some(if changed { "cancel" } else { "trust" }));
            dialog.set_close_response("cancel");
            let r = dialog.choose_future(&parent()).await;
            let _ = reply.send(r == "trust");
        }
        Prompt::Certificate { host, fingerprint, reason, reply } => {
            let dialog = adw::AlertDialog::new(
                Some(&i18n("Untrusted Certificate")),
                Some(&i18n_f(
                    "The certificate of {host} is not trusted. {reason} Trust it only if you know the server uses this certificate.",
                    &[("host", &host), ("reason", &reason)],
                )),
            );
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let l = gtk::Label::new(Some("SHA-256"));
            l.add_css_class("dim-label");
            l.add_css_class("caption");
            content.append(&l);
            content.append(&mono(&fingerprint));
            dialog.set_extra_child(Some(&content));
            dialog.add_responses(&[("cancel", &i18n("Cancel")), ("trust", &i18n("Trust and Connect"))]);
            dialog.set_response_appearance("trust", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let r = dialog.choose_future(&parent()).await;
            let _ = reply.send(r == "trust");
        }
        Prompt::Password { site_name, address, note, can_remember, reply } => {
            let dialog = adw::AlertDialog::new(
                Some(&i18n_f("Sign In to {site}", &[("site", &site_name)])),
                Some(&address),
            );
            let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
            if let Some(note) = note {
                let l = gtk::Label::new(Some(&note));
                l.add_css_class("error");
                l.set_wrap(true);
                content.append(&l);
            }
            let list = gtk::ListBox::new();
            list.add_css_class("boxed-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            let pw = adw::PasswordEntryRow::new();
            pw.set_title(&i18n("Password"));
            pw.set_activates_default(true);
            list.append(&pw);
            let remember = adw::SwitchRow::new();
            remember.set_title(&i18n("Remember Password"));
            remember.set_active(true);
            if can_remember {
                list.append(&remember);
            }
            content.append(&list);
            dialog.set_extra_child(Some(&content));
            dialog.add_responses(&[("cancel", &i18n("Cancel")), ("ok", &i18n("Connect"))]);
            dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("ok"));
            dialog.set_close_response("cancel");
            let p = pw.clone();
            glib::idle_add_local_once(move || {
                p.grab_focus();
            });
            let r = dialog.choose_future(&parent()).await;
            let _ = reply.send((r == "ok").then(|| (pw.text().to_string(), can_remember && remember.is_active())));
        }
        // The refusal itself is in the console; the dialog says what to do.
        Prompt::InstallKey { site_name, address, reason: _, keys, note, reply } => {
            let dialog = adw::AlertDialog::new(
                Some(&i18n_f("Install Your Key on {site}?", &[("site", &site_name)])),
                Some(&i18n_f(
                    "The server refused your key. Sign in once with the password for {address} and the key is added to ~/.ssh/authorized_keys there, as ssh-copy-id does.",
                    &[("address", &address)],
                )),
            );
            let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
            // Which keys: their type and comment, the body is no use to read.
            let names: Vec<String> = keys
                .iter()
                .map(|k| {
                    let f: Vec<&str> = k.split_whitespace().collect();
                    match f.as_slice() {
                        [kind, _, comment @ ..] if !comment.is_empty() => format!("{kind} {}", comment.join(" ")),
                        [kind, ..] => kind.to_string(),
                        [] => String::new(),
                    }
                })
                .collect();
            let list = gtk::Label::new(Some(&names.join("\n")));
            list.add_css_class("monospace");
            list.add_css_class("caption");
            list.add_css_class("dim-label");
            list.set_wrap(true);
            content.append(&list);
            if let Some(note) = note {
                let l = gtk::Label::new(Some(&note));
                l.add_css_class("error");
                l.set_wrap(true);
                content.append(&l);
            }
            let rows = gtk::ListBox::new();
            rows.add_css_class("boxed-list");
            rows.set_selection_mode(gtk::SelectionMode::None);
            let pw = adw::PasswordEntryRow::new();
            pw.set_title(&i18n("Password"));
            pw.set_activates_default(true);
            rows.append(&pw);
            content.append(&rows);
            dialog.set_extra_child(Some(&content));
            dialog.add_responses(&[("cancel", &i18n("Cancel")), ("ok", &i18n("Install Key"))]);
            dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("ok"));
            dialog.set_close_response("cancel");
            let p = pw.clone();
            glib::idle_add_local_once(move || {
                p.grab_focus();
            });
            let r = dialog.choose_future(&parent()).await;
            let _ = reply.send((r == "ok").then(|| pw.text().to_string()));
        }
        Prompt::Secret { host, prompt, reply } => {
            let dialog = adw::AlertDialog::new(Some(&host), Some(&prompt));
            let list = gtk::ListBox::new();
            list.add_css_class("boxed-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            let pw = adw::PasswordEntryRow::new();
            let lower = prompt.to_lowercase();
            pw.set_title(&if lower.contains("passphrase") {
                i18n("Passphrase")
            } else if lower.contains("password") {
                i18n("Password")
            } else {
                i18n("Answer")
            });
            pw.set_activates_default(true);
            list.append(&pw);
            dialog.set_extra_child(Some(&list));
            dialog.add_responses(&[("cancel", &i18n("Cancel")), ("ok", &i18n("Continue"))]);
            dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("ok"));
            dialog.set_close_response("cancel");
            let r = dialog.choose_future(&parent()).await;
            let _ = reply.send((r == "ok").then(|| pw.text().to_string()));
        }
        Prompt::Conflict { name, upload, source_size, source_mtime, dest_size, dest_mtime, reply } => {
            let describe = |size: Option<u64>, mtime: Option<i64>| {
                let mut parts = Vec::new();
                if let Some(s) = size {
                    parts.push(format_size(s));
                }
                if mtime.is_some() {
                    parts.push(format_date(mtime, crate::config::DateStyle::Full));
                }
                parts.join(", ")
            };
            let (src_place, dst_place) = if upload {
                (i18n("This computer"), i18n("The server"))
            } else {
                (i18n("The server"), i18n("This computer"))
            };
            let body = format!(
                "{}: {}\n{}: {}",
                dst_place,
                describe(dest_size, dest_mtime),
                src_place,
                describe(source_size, source_mtime)
            );
            let dialog = adw::AlertDialog::new(
                Some(&i18n_f("“{name}” Already Exists", &[("name", &name)])),
                Some(&body),
            );
            let all = gtk::CheckButton::with_label(&i18n("Do the same for the rest of this transfer"));
            all.set_halign(gtk::Align::Center);
            dialog.set_extra_child(Some(&all));
            dialog.add_responses(&[
                ("cancel", &i18n("Stop Transfer")),
                ("skip", &i18n("Skip")),
                ("rename", &i18n("Keep Both")),
            ]);
            let can_resume = matches!((source_size, dest_size), (Some(s), Some(d)) if d < s);
            if can_resume {
                dialog.add_response("resume", &i18n("Resume"));
            }
            dialog.add_response("overwrite", &i18n("Replace"));
            dialog.set_response_appearance("overwrite", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("skip"));
            dialog.set_close_response("cancel");
            let r = dialog.choose_future(&parent()).await;
            let policy = match r.as_str() {
                "skip" => ConflictPolicy::Skip,
                "rename" => ConflictPolicy::Rename,
                "resume" => ConflictPolicy::Resume,
                "overwrite" => ConflictPolicy::Overwrite,
                _ => ConflictPolicy::Ask,
            };
            let _ = reply.send((policy, all.is_active()));
        }
    }
}
