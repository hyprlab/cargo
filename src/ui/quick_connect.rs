//! Quick Connect: a server without saving it first. The connection shows
//! in the rail while it is open, and its menu can keep it as a site.

use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::i18n;
use crate::remote::{AuthMethod, Protocol};
use crate::sites::Site;
use crate::ui::window::Win;
use crate::ui::{combo_row, entry_row};

/// A pasted address ("sftp://me@example.com:2222/var/www") taken apart.
fn parse_url(text: &str) -> Option<(Protocol, String, u16, String, String)> {
    let url = url::Url::parse(text.trim()).ok()?;
    let p = match url.scheme() {
        "ftp" => Protocol::Ftp,
        "ftps" => Protocol::Ftps,
        "sftp" | "ssh" => Protocol::Sftp,
        "dav" | "webdav" | "http" => Protocol::WebDav,
        "davs" | "webdavs" | "https" => Protocol::WebDavs,
        "s3" => Protocol::S3,
        _ => return None,
    };
    let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy().into_owned();
    Some((p, url.host_str()?.to_string(), url.port().unwrap_or(0), user, url.path().to_string()))
}

pub fn open(win: &Rc<Win>) {
    let dialog = adw::Dialog::new();
    dialog.set_title(&i18n("Quick Connect"));
    dialog.set_content_width(460);
    let header = adw::HeaderBar::new();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    group.set_description(Some(&i18n("An address such as sftp://me@example.com fills in the rest.")));
    let protocols: Vec<String> = Protocol::ALL.iter().map(|p| p.label().to_string()).collect();
    let protocol = combo_row(&i18n("Protocol"), "", &protocols, 0);
    let host = entry_row(&i18n("Server"), "");
    let port = adw::SpinRow::with_range(0.0, 65535.0, 1.0);
    port.set_title(&i18n("Port"));
    port.set_value(f64::from(Protocol::Sftp.default_port()));
    let user = entry_row(&i18n("User Name"), "");
    let password = adw::PasswordEntryRow::new();
    password.set_title(&i18n("Password"));
    password.set_activates_default(true);
    for r in [protocol.upcast_ref::<gtk::Widget>(), host.upcast_ref(), port.upcast_ref(), user.upcast_ref(), password.upcast_ref()] {
        group.add(r);
    }
    page.add(&group);
    let connect = gtk::Button::with_label(&i18n("Connect"));
    connect.add_css_class("pill");
    connect.add_css_class("suggested-action");
    connect.set_halign(gtk::Align::Center);
    connect.set_sensitive(false);
    let button_group = adw::PreferencesGroup::new();
    button_group.add(&connect);
    page.add(&button_group);
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&connect));

    let (pr, po) = (protocol.clone(), port.clone());
    protocol.connect_selected_notify(move |r| {
        if let Some(p) = Protocol::ALL.get(r.selected() as usize) {
            if Protocol::ALL.iter().any(|q| f64::from(q.default_port()) == po.value()) {
                po.set_value(f64::from(p.default_port()));
            }
        }
        let _ = &pr;
    });
    let start_path = Rc::new(std::cell::RefCell::new(String::new()));
    let (c, pr, po, us, sp) = (connect.clone(), protocol.clone(), port.clone(), user.clone(), start_path.clone());
    host.connect_changed(move |h| {
        let text = h.text().to_string();
        if let Some((p, server, port, user, path)) = parse_url(&text) {
            if path.len() > 1 {
                *sp.borrow_mut() = path;
            }
            if let Some(i) = Protocol::ALL.iter().position(|q| *q == p) {
                pr.set_selected(i as u32);
            }
            po.set_value(f64::from(if port == 0 { p.default_port() } else { port }));
            if !user.is_empty() {
                us.set_text(&user);
            }
            h.set_text(&server);
            return;
        }
        c.set_sensitive(!text.trim().is_empty() && !text.contains(' '));
    });

    let (d, w) = (dialog.clone(), Rc::downgrade(win));
    connect.connect_clicked(move |_| {
        let Some(w) = w.upgrade() else { return };
        let p = Protocol::ALL.get(protocol.selected() as usize).copied().unwrap_or(Protocol::Sftp);
        let pw = password.text().to_string();
        let mut site = Site::new(&w.sites.borrow());
        site.protocol = p;
        site.host = host.text().trim().to_string();
        let port_value = port.value() as u16;
        site.port = if port_value == p.default_port() { 0 } else { port_value };
        site.user = user.text().trim().to_string();
        site.auth = if site.user.is_empty() && p.is_ftp() {
            AuthMethod::Anonymous
        } else if p == Protocol::Sftp && pw.is_empty() {
            AuthMethod::Agent
        } else {
            AuthMethod::Password
        };
        site.transient = true;
        site.remote_path = start_path.borrow().clone();
        crate::secrets::set_transient(&site.id, &pw);
        d.close();
        w.add_transient(site);
    });
    dialog.present(Some(&win.window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_address() {
        let (p, h, port, u, path) = parse_url("sftp://me@example.com:2222/var/www").unwrap();
        assert_eq!(p, Protocol::Sftp);
        assert_eq!((h.as_str(), port, u.as_str(), path.as_str()), ("example.com", 2222, "me", "/var/www"));
        assert!(parse_url("example.com").is_none());
    }
}
