//! Settings → Sites (the rail's sites, each opening the editor as a page
//! of its own) and Settings → Trusted Keys (server keys and certificates
//! the user has accepted).

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;

use super::Prefs;
use crate::i18n::{i18n, i18n_f};
use crate::sites::Site;
use crate::ui::editor::SiteForm;
use crate::ui::window::Win;

pub struct SitesPage {
    pub root: adw::NavigationView,
    list: gtk::ListBox,
    stack: gtk::Stack,
    win: Weak<Win>,
    css: gtk::CssProvider,
    editing: RefCell<Option<Rc<SiteForm>>>,
}

impl SitesPage {
    pub fn new(prefs: &Rc<Prefs>) -> Rc<SitesPage> {
        let root = adw::NavigationView::new();
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        let add = gtk::Button::from_icon_name("list-add-symbolic");
        add.set_tooltip_text(Some(&i18n("Add Site")));
        header.pack_start(&add);
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("network-server-symbolic"));
        empty.set_title(&i18n("No Sites"));
        empty.set_description(Some(&i18n("Sites added here appear in the rail, one click from connecting.")));
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::new();
        group.set_description(Some(&i18n("The rail shows them in this order.")));
        group.add(&list);
        page.add(&group);
        let stack = gtk::Stack::new();
        stack.add_named(&page, Some("list"));
        stack.add_named(&empty, Some("empty"));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&stack));
        let nav = adw::NavigationPage::new(&view, &i18n("Sites"));
        nav.set_tag(Some("sites"));
        root.add(&nav);
        let css = gtk::CssProvider::new();
        if let Some(d) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        }
        let s = Rc::new(SitesPage {
            root,
            list,
            stack: stack.clone(),
            win: prefs.win.clone(),
            css,
            editing: RefCell::new(None),
        });
        let me = Rc::downgrade(&s);
        add.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                let sites = me.win.upgrade().map(|w| w.sites.borrow().clone()).unwrap_or_default();
                me.edit(Site::new(&sites), true);
            }
        });
        let me = Rc::downgrade(&s);
        if let Some(w) = s.win.upgrade() {
            w.on_sites_changed.borrow_mut().push(Rc::new(move || {
                if let Some(me) = me.upgrade() {
                    me.refresh();
                }
            }));
        }
        let me = Rc::downgrade(&s);
        s.list.connect_row_activated(move |_, row| {
            let Some(me) = me.upgrade() else { return };
            let id = row.widget_name().to_string();
            if let Some(site) = me.win.upgrade().and_then(|w| w.site(&id)) {
                me.edit(site, false);
            }
        });
        s.refresh();
        s
    }

    pub fn refresh(&self) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let Some(win) = self.win.upgrade() else { return };
        let sites: Vec<Site> = win.sites.borrow().iter().filter(|s| !s.transient).cloned().collect();
        let mut css = String::new();
        for s in &sites {
            css.push_str(&format!(
                ".site-color-{} {{ background-color: {}; color: white; }}\n",
                s.id,
                if gtk::gdk::RGBA::parse(&s.color).is_ok() { s.color.as_str() } else { crate::sites::PALETTE[0] }
            ));
            let row = adw::ActionRow::new();
            row.set_widget_name(&s.id);
            row.set_title(&glib::markup_escape_text(&s.display_name()));
            row.set_subtitle(&glib::markup_escape_text(&format!("{} · {}", s.address(), s.protocol.label())));
            row.set_activatable(true);
            let disc = gtk::Label::new(Some(&if s.emoji.is_empty() { s.initials() } else { s.emoji.clone() }));
            disc.add_css_class("account-circle");
            disc.add_css_class("settings-site-disc");
            disc.add_css_class(&format!("site-color-{}", s.id));
            disc.set_valign(gtk::Align::Center);
            disc.set_size_request(32, 32);
            row.add_prefix(&disc);
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            self.list.append(&row);
        }
        self.css.load_from_string(&css);
        self.stack
            .set_visible_child_name(if sites.is_empty() { "empty" } else { "list" });
    }

    /// Open the editor as a page; Cancel and Save in its header.
    fn edit(self: &Rc<Self>, site: Site, is_new: bool) {
        let form = SiteForm::new(site.clone());
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        let cancel = gtk::Button::with_label(&i18n("Cancel"));
        let save = gtk::Button::with_label(&if is_new { i18n("Add") } else { i18n("Save") });
        save.add_css_class("suggested-action");
        header.pack_start(&cancel);
        header.pack_end(&save);
        if !is_new {
            let remove_group = adw::PreferencesGroup::new();
            let remove = gtk::Button::with_label(&i18n("Remove Site"));
            remove.add_css_class("pill");
            remove.add_css_class("destructive-action");
            remove.set_halign(gtk::Align::Center);
            remove_group.add(&remove);
            form.page.add(&remove_group);
            let (me, id) = (Rc::downgrade(self), site.id.clone());
            remove.connect_clicked(move |_| {
                let Some(me) = me.upgrade() else { return };
                let id = id.clone();
                glib::spawn_future_local(async move {
                    let Some(win) = me.win.upgrade() else { return };
                    let name = win.site(&id).map(|s| s.display_name()).unwrap_or_default();
                    let ok = crate::ui::dialogs::confirm(
                        &i18n_f("Remove {site}?", &[("site", &name)]),
                        &i18n("The site and its saved password are removed. Nothing on the server changes."),
                        &i18n("Remove"),
                        true,
                    )
                    .await;
                    if ok {
                        win.remove_site(&id);
                        me.root.pop();
                    }
                });
            });
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&form.page));
        let page = adw::NavigationPage::new(&view, &if is_new { i18n("New Site") } else { site.display_name() });
        // Leaving takes Cancel or Save, so no edit is lost to a stray Back.
        page.set_can_pop(false);
        let s = save.clone();
        form.connect_change(move |ok| s.set_sensitive(ok));
        let root = self.root.clone();
        let p = page.clone();
        cancel.connect_clicked(move |_| {
            p.set_can_pop(true);
            root.pop();
        });
        let (me, f, p) = (Rc::downgrade(self), form.clone(), page.clone());
        save.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            if !f.valid() {
                return;
            }
            let (site, secret) = f.collect();
            if let Some(w) = me.win.upgrade() {
                w.save_site(site, secret);
            }
            p.set_can_pop(true);
            me.root.pop();
        });
        *self.editing.borrow_mut() = Some(form);
        self.root.push(&page);
    }
}

/// One line of the known hosts file: hosts, key type, key.
fn known_hosts() -> Vec<(String, String, String)> {
    let path = crate::paths::data_dir().join("known_hosts");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            Some((parts.next()?.to_string(), parts.next()?.to_string(), l.to_string()))
        })
        .collect()
}

fn forget_host(line: &str) {
    let path = crate::paths::data_dir().join("known_hosts");
    let text: String = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| *l != line)
        .map(|l| format!("{l}\n"))
        .collect();
    let _ = crate::paths::write_atomic(&path, text.as_bytes());
}

pub fn trust_page() -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let keys = adw::PreferencesGroup::new();
    keys.set_title(&i18n("Server Keys"));
    keys.set_description(Some(&i18n("SFTP servers trusted here. Keys in ~/.ssh/known_hosts are also read, never changed.")));
    page.add(&keys);
    let certs = adw::PreferencesGroup::new();
    certs.set_title(&i18n("Certificates"));
    certs.set_description(Some(&i18n("Certificates accepted for servers the system does not trust.")));
    page.add(&certs);
    fill_trust(&keys, &certs);
    page
}

fn fill_trust(keys: &adw::PreferencesGroup, certs: &adw::PreferencesGroup) {
    thread_local! {
        static ROWS: RefCell<Vec<gtk::Widget>> = const { RefCell::new(Vec::new()) };
    }
    // Each row goes from the group it is in: both groups' rows share one
    // list.
    ROWS.with(|rows| {
        for r in rows.borrow_mut().drain(..) {
            if let Some(g) = r
                .ancestor(adw::PreferencesGroup::static_type())
                .and_downcast::<adw::PreferencesGroup>()
            {
                g.remove(&r);
            }
        }
    });
    let mut added = Vec::new();
    let hosts = known_hosts();
    if hosts.is_empty() {
        let r = adw::ActionRow::new();
        r.set_title(&i18n("None yet"));
        r.add_css_class("dim-label");
        keys.add(&r);
        added.push(r.upcast());
    }
    for (host, kind, line) in hosts {
        let r = adw::ActionRow::new();
        r.set_title(&glib::markup_escape_text(&host));
        r.set_subtitle(&kind);
        let b = gtk::Button::from_icon_name("user-trash-symbolic");
        b.add_css_class("flat");
        b.set_valign(gtk::Align::Center);
        b.set_tooltip_text(Some(&i18n("Forget")));
        let (k, c) = (keys.clone(), certs.clone());
        b.connect_clicked(move |_| {
            forget_host(&line);
            fill_trust(&k, &c);
        });
        r.add_suffix(&b);
        keys.add(&r);
        added.push(r.upcast());
    }
    let trusted = crate::remote::tls::trusted_list();
    if trusted.is_empty() {
        let r = adw::ActionRow::new();
        r.set_title(&i18n("None yet"));
        r.add_css_class("dim-label");
        certs.add(&r);
        added.push(r.upcast());
    }
    for (host, fp) in trusted {
        let r = adw::ActionRow::new();
        r.set_title(&glib::markup_escape_text(&host));
        r.set_subtitle(&fp);
        r.add_css_class("property");
        let b = gtk::Button::from_icon_name("user-trash-symbolic");
        b.add_css_class("flat");
        b.set_valign(gtk::Align::Center);
        b.set_tooltip_text(Some(&i18n("Forget")));
        let (k, c) = (keys.clone(), certs.clone());
        b.connect_clicked(move |_| {
            crate::remote::tls::forget(&host, &fp);
            fill_trust(&k, &c);
        });
        r.add_suffix(&b);
        certs.add(&r);
        added.push(r.upcast());
    }
    ROWS.with(|rows| *rows.borrow_mut() = added);
}
