//! The site editor: a preview of the site's circle at the top, then the
//! server, the sign-in, the folders it opens on, the protocol's own
//! options and the circle's look. It opens as a dialog from the rail, and
//! as a page of Settings → Sites.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::i18n::{i18n, i18n_f};
use crate::remote::{AuthMethod, FtpMode, Protocol};
use crate::sites::{Site, PALETTE};
use crate::ui::window::Win;
use crate::ui::{combo_row, entry_row, switch_row};

/// S3 services and their endpoints, filled in when picked.
const S3_SERVICES: &[(&str, &str, bool)] = &[
    ("Amazon S3", "s3.amazonaws.com", false),
    ("Backblaze B2", "s3.us-west-004.backblazeb2.com", true),
    ("Cloudflare R2", "ACCOUNT_ID.r2.cloudflarestorage.com", true),
    ("DigitalOcean Spaces", "nyc3.digitaloceanspaces.com", false),
    ("Wasabi", "s3.wasabisys.com", false),
];

pub struct SiteForm {
    pub page: adw::PreferencesPage,
    site: RefCell<Site>,
    name: adw::EntryRow,
    protocol: adw::ComboRow,
    host: adw::EntryRow,
    port: adw::SpinRow,
    user: adw::EntryRow,
    auth: adw::ComboRow,
    secret: adw::PasswordEntryRow,
    secret_dirty: Rc<Cell<bool>>,
    key_row: adw::ActionRow,
    key_path: RefCell<String>,
    remote_path: adw::EntryRow,
    local_row: adw::ActionRow,
    local_path: RefCell<String>,
    passive: adw::SwitchRow,
    verify: adw::SwitchRow,
    base_path: adw::EntryRow,
    s3_service: adw::ComboRow,
    region: adw::EntryRow,
    path_style: adw::SwitchRow,
    color: RefCell<String>,
    /// The palette's swatches, and the custom one after them.
    swatches: RefCell<Vec<(&'static str, gtk::Button)>>,
    custom: gtk::Button,
    emoji: RefCell<String>,
    emoji_row: adw::ActionRow,
    /// The site's own copy of its picture (see `disc::store_picture`).
    picture: RefCell<String>,
    picture_row: adw::ActionRow,
    preview: adw::Bin,
    test_row: adw::ActionRow,
    ftp_group: adw::PreferencesGroup,
    tls_group: adw::PreferencesGroup,
    dav_group: adw::PreferencesGroup,
    s3_group: adw::PreferencesGroup,
    on_change: RefCell<Option<Rc<dyn Fn(bool)>>>,
}

/// The auth methods offered for a protocol.
fn auth_choices(p: Protocol) -> Vec<AuthMethod> {
    match p {
        Protocol::Sftp => vec![AuthMethod::Password, AuthMethod::KeyFile, AuthMethod::Agent],
        Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit => {
            vec![AuthMethod::Password, AuthMethod::Anonymous]
        }
        Protocol::WebDav | Protocol::WebDavs => vec![AuthMethod::Password, AuthMethod::Anonymous],
        Protocol::S3 => vec![AuthMethod::Password],
    }
}

fn auth_label(a: &AuthMethod) -> String {
    match a {
        AuthMethod::Password => i18n("Password"),
        AuthMethod::KeyFile => i18n("Key File"),
        AuthMethod::Agent => i18n("SSH Agent"),
        AuthMethod::Anonymous => i18n("Anonymous"),
    }
}

impl SiteForm {
    pub fn new(site: Site) -> Rc<SiteForm> {
        let page = adw::PreferencesPage::new();

        // The circle, as the rail will show it.
        let preview = adw::Bin::new();
        preview.set_halign(gtk::Align::Center);
        preview.add_css_class("site-preview");
        let head = adw::PreferencesGroup::new();
        head.add(&preview);
        page.add(&head);

        let protocols: Vec<String> = Protocol::ALL.iter().map(|p| p.label().to_string()).collect();
        let proto_index = Protocol::ALL.iter().position(|p| *p == site.protocol).unwrap_or(0) as u32;
        let server = adw::PreferencesGroup::new();
        server.set_title(&i18n("Server"));
        let name = entry_row(&i18n("Name"), &site.name);
        let protocol = combo_row(&i18n("Protocol"), "", &protocols, proto_index);
        let host = entry_row(&i18n("Server"), &site.host);
        host.set_input_purpose(gtk::InputPurpose::Url);
        let port = adw::SpinRow::with_range(0.0, 65535.0, 1.0);
        port.set_title(&i18n("Port"));
        port.set_value(f64::from(if site.port == 0 { site.protocol.default_port() } else { site.port }));
        server.add(&name);
        server.add(&protocol);
        server.add(&host);
        server.add(&port);
        page.add(&server);

        let sign_in = adw::PreferencesGroup::new();
        sign_in.set_title(&i18n("Sign In"));
        let user = entry_row(&i18n("User Name"), &site.user);
        let auth = combo_row(&i18n("Method"), "", &[], 0);
        let secret = adw::PasswordEntryRow::new();
        secret.set_title(&i18n("Password"));
        let key_row = adw::ActionRow::new();
        key_row.set_title(&i18n("Key File"));
        let key_btn = gtk::Button::with_label(&i18n("Choose…"));
        key_btn.set_valign(gtk::Align::Center);
        key_row.add_suffix(&key_btn);
        sign_in.add(&user);
        sign_in.add(&auth);
        sign_in.add(&key_row);
        sign_in.add(&secret);
        page.add(&sign_in);

        let folders = adw::PreferencesGroup::new();
        folders.set_title(&i18n("Folders"));
        let remote_path = entry_row(&i18n("Folder on the Server"), &site.remote_path);
        let local_row = adw::ActionRow::new();
        local_row.set_title(&i18n("Folder on This Computer"));
        let local_btn = gtk::Button::with_label(&i18n("Choose…"));
        local_btn.set_valign(gtk::Align::Center);
        let local_clear = gtk::Button::from_icon_name("edit-clear-symbolic");
        local_clear.add_css_class("flat");
        local_clear.set_valign(gtk::Align::Center);
        local_clear.set_tooltip_text(Some(&i18n("Clear")));
        local_row.add_suffix(&local_clear);
        local_row.add_suffix(&local_btn);
        folders.add(&remote_path);
        folders.add(&local_row);
        page.add(&folders);

        let ftp_group = adw::PreferencesGroup::new();
        ftp_group.set_title(&i18n("FTP"));
        let passive = switch_row(&i18n("Passive Mode"), &i18n("Off only when the server asks for active mode."), site.ftp_mode == FtpMode::Passive);
        ftp_group.add(&passive);
        page.add(&ftp_group);

        let tls_group = adw::PreferencesGroup::new();
        tls_group.set_title(&i18n("Security"));
        let verify = switch_row(
            &i18n("Verify Certificates"),
            &i18n("Off accepts any certificate, without asking."),
            site.verify_tls,
        );
        tls_group.add(&verify);
        page.add(&tls_group);

        let dav_group = adw::PreferencesGroup::new();
        dav_group.set_title(&i18n("WebDAV"));
        let base_path = entry_row(&i18n("Path on the Server"), &site.base_path);
        dav_group.add(&base_path);
        page.add(&dav_group);

        let s3_group = adw::PreferencesGroup::new();
        s3_group.set_title(&i18n("Storage Service"));
        let mut services: Vec<String> = S3_SERVICES.iter().map(|(n, _, _)| n.to_string()).collect();
        services.push(i18n("Other"));
        let service_index = S3_SERVICES
            .iter()
            .position(|(_, h, _)| *h == site.host)
            .unwrap_or(if site.host.is_empty() { 0 } else { S3_SERVICES.len() }) as u32;
        let s3_service = combo_row(&i18n("Service"), "", &services, service_index);
        let region = entry_row(&i18n("Region"), &site.region);
        let path_style = switch_row(
            &i18n("Bucket in the Path"),
            &i18n("Most services other than Amazon S3 need this."),
            site.path_style,
        );
        s3_group.add(&s3_service);
        s3_group.add(&region);
        s3_group.add(&path_style);
        page.add(&s3_group);

        let look = adw::PreferencesGroup::new();
        look.set_title(&i18n("Rail"));
        let swatches = gtk::FlowBox::new();
        swatches.set_selection_mode(gtk::SelectionMode::None);
        swatches.set_max_children_per_line(11);
        swatches.set_min_children_per_line(5);
        swatches.set_halign(gtk::Align::Start);
        swatches.set_margin_top(6);
        swatches.set_margin_bottom(6);
        let color_row = adw::ActionRow::new();
        color_row.set_title(&i18n("Color"));
        // An emoji or a picture in place of the initials.
        let emoji_row = adw::ActionRow::new();
        emoji_row.set_title(&i18n("Emoji"));
        let emoji_btn = gtk::Button::with_label(&i18n("Choose…"));
        emoji_btn.set_valign(gtk::Align::Center);
        let emoji_clear = gtk::Button::from_icon_name("edit-clear-symbolic");
        emoji_clear.add_css_class("flat");
        emoji_clear.set_valign(gtk::Align::Center);
        emoji_clear.set_tooltip_text(Some(&i18n("Clear")));
        emoji_row.add_suffix(&emoji_clear);
        emoji_row.add_suffix(&emoji_btn);
        let picture_row = adw::ActionRow::new();
        picture_row.set_title(&i18n("Picture"));
        let picture_btn = gtk::Button::with_label(&i18n("Choose…"));
        picture_btn.set_valign(gtk::Align::Center);
        let picture_clear = gtk::Button::from_icon_name("edit-clear-symbolic");
        picture_clear.add_css_class("flat");
        picture_clear.set_valign(gtk::Align::Center);
        picture_clear.set_tooltip_text(Some(&i18n("Clear")));
        picture_row.add_suffix(&picture_clear);
        picture_row.add_suffix(&picture_btn);
        look.add(&color_row);
        let sw_holder = adw::PreferencesRow::new();
        sw_holder.set_activatable(false);
        sw_holder.set_child(Some(&swatches));
        look.add(&sw_holder);
        look.add(&emoji_row);
        look.add(&picture_row);
        page.add(&look);

        let test = adw::PreferencesGroup::new();
        let test_row = adw::ActionRow::new();
        test_row.set_title(&i18n("Test Connection"));
        test_row.set_activatable(true);
        test_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        test.add(&test_row);
        page.add(&test);

        // Any color beyond the palette, from GTK's color chooser.
        let custom = gtk::Button::new();
        custom.add_css_class("color-swatch");
        custom.add_css_class("swatch-custom");
        custom.set_size_request(28, 28);
        custom.set_tooltip_text(Some(&i18n("Custom Color…")));

        let (site_emoji, site_picture) = (site.emoji.clone(), site.picture.clone());
        let form = Rc::new(SiteForm {
            page,
            key_path: RefCell::new(site.key_path.clone()),
            local_path: RefCell::new(site.local_path.clone()),
            color: RefCell::new(site.color.clone()),
            swatches: RefCell::new(Vec::new()),
            custom: custom.clone(),
            site: RefCell::new(site),
            name,
            protocol,
            host,
            port,
            user,
            auth,
            secret,
            secret_dirty: Rc::new(Cell::new(false)),
            key_row,
            remote_path,
            local_row,
            passive,
            verify,
            base_path,
            s3_service,
            region,
            path_style,
            emoji: RefCell::new(site_emoji),
            emoji_row,
            picture: RefCell::new(site_picture),
            picture_row,
            preview,
            test_row,
            ftp_group,
            tls_group,
            dav_group,
            s3_group,
            on_change: RefCell::new(None),
        });

        for color in PALETTE {
            let b = gtk::Button::new();
            b.add_css_class("color-swatch");
            b.add_css_class(&format!("swatch-{}", &color[1..]));
            b.set_size_request(28, 28);
            b.set_tooltip_text(Some(color));
            let f = Rc::downgrade(&form);
            b.connect_clicked(move |_| {
                if let Some(f) = f.upgrade() {
                    *f.color.borrow_mut() = color.to_string();
                    f.changed();
                }
            });
            swatches.append(&b);
            form.swatches.borrow_mut().push((color, b));
        }
        let f = Rc::downgrade(&form);
        form.custom.connect_clicked(move |b| {
            let Some(f) = f.upgrade() else { return };
            let dialog = gtk::ColorDialog::new();
            dialog.set_title(&i18n("Custom Color"));
            dialog.set_with_alpha(false);
            let initial = gtk::gdk::RGBA::parse(f.color.borrow().as_str()).ok();
            let parent = b.root().and_downcast::<gtk::Window>();
            let f = Rc::downgrade(&f);
            dialog.choose_rgba(parent.as_ref(), initial.as_ref(), gio::Cancellable::NONE, move |r| {
                let (Some(f), Ok(c)) = (f.upgrade(), r) else { return };
                let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                *f.color.borrow_mut() = format!("#{:02x}{:02x}{:02x}", byte(c.red()), byte(c.green()), byte(c.blue()));
                f.changed();
            });
        });
        swatches.append(&form.custom);
        form.wire(&key_btn, &local_btn, &local_clear);
        form.wire_face(&emoji_btn, &emoji_clear, &picture_btn, &picture_clear);
        form.protocol_changed(false);
        form.load_secret();
        form.changed();
        form
    }

    fn wire(self: &Rc<Self>, key_btn: &gtk::Button, local_btn: &gtk::Button, local_clear: &gtk::Button) {
        let me = Rc::downgrade(self);
        let on = move || {
            if let Some(me) = me.upgrade() {
                me.changed();
            }
        };
        for row in [&self.name, &self.host, &self.user, &self.remote_path, &self.base_path, &self.region] {
            let on = on.clone();
            row.connect_changed(move |_| on());
        }
        let me = Rc::downgrade(self);
        self.protocol.connect_selected_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.protocol_changed(true);
                me.changed();
            }
        });
        let me = Rc::downgrade(self);
        self.auth.connect_selected_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.auth_changed();
                me.changed();
            }
        });
        let me = Rc::downgrade(self);
        self.s3_service.connect_selected_notify(move |r| {
            let Some(me) = me.upgrade() else { return };
            if let Some((_, host, path)) = S3_SERVICES.get(r.selected() as usize) {
                me.host.set_text(host);
                me.path_style.set_active(*path);
            }
        });
        let dirty = self.secret_dirty.clone();
        self.secret.connect_changed(move |_| dirty.set(true));

        let me = Rc::downgrade(self);
        key_btn.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            let dialog = gtk::FileDialog::new();
            dialog.set_title(&i18n("Choose a Key File"));
            dialog.set_initial_folder(Some(&gio::File::for_path(crate::paths::home().join(".ssh"))));
            let m = Rc::downgrade(&me);
            dialog.open(crate::ui::active_window().as_ref(), gio::Cancellable::NONE, move |r| {
                if let (Ok(f), Some(me)) = (r, m.upgrade()) {
                    if let Some(p) = f.path() {
                        *me.key_path.borrow_mut() = p.to_string_lossy().into_owned();
                        me.changed();
                    }
                }
            });
        });
        let me = Rc::downgrade(self);
        local_btn.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            let dialog = gtk::FileDialog::new();
            dialog.set_title(&i18n("Choose a Folder"));
            let m = Rc::downgrade(&me);
            dialog.select_folder(crate::ui::active_window().as_ref(), gio::Cancellable::NONE, move |r| {
                if let (Ok(f), Some(me)) = (r, m.upgrade()) {
                    if let Some(p) = f.path() {
                        *me.local_path.borrow_mut() = p.to_string_lossy().into_owned();
                        me.changed();
                    }
                }
            });
        });
        let me = Rc::downgrade(self);
        local_clear.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.local_path.borrow_mut().clear();
                me.changed();
            }
        });
        let me = Rc::downgrade(self);
        self.test_row.connect_activated(move |_| {
            if let Some(me) = me.upgrade() {
                me.test();
            }
        });
    }

    /// The emoji picker and the picture chooser. One replaces the other.
    fn wire_face(
        self: &Rc<Self>,
        emoji_btn: &gtk::Button,
        emoji_clear: &gtk::Button,
        picture_btn: &gtk::Button,
        picture_clear: &gtk::Button,
    ) {
        let me = Rc::downgrade(self);
        emoji_btn.connect_clicked(move |b| {
            let m = me.clone();
            crate::ui::emoji::pick(b, move |e| {
                if let Some(me) = m.upgrade() {
                    *me.emoji.borrow_mut() = e;
                    me.picture.borrow_mut().clear();
                    me.changed();
                }
            });
        });
        let me = Rc::downgrade(self);
        emoji_clear.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.emoji.borrow_mut().clear();
                me.changed();
            }
        });
        let me = Rc::downgrade(self);
        picture_btn.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&i18n("Pictures")));
            filter.add_pixbuf_formats();
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::new();
            dialog.set_title(&i18n("Choose a Picture"));
            dialog.set_filters(Some(&filters));
            let m = Rc::downgrade(&me);
            dialog.open(crate::ui::active_window().as_ref(), gio::Cancellable::NONE, move |r| {
                let (Ok(f), Some(me)) = (r, m.upgrade()) else { return };
                let Some(path) = f.path() else { return };
                let id = me.site.borrow().id.clone();
                match crate::ui::disc::store_picture(&id, &path) {
                    Ok(stored) => {
                        *me.picture.borrow_mut() = stored.to_string_lossy().into_owned();
                        me.emoji.borrow_mut().clear();
                        me.picture_row.remove_css_class("error");
                    }
                    Err(e) => {
                        me.picture_row.add_css_class("error");
                        tracing::warn!("picture {path:?}: {e}");
                    }
                }
                me.changed();
            });
        });
        let me = Rc::downgrade(self);
        picture_clear.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.picture.borrow_mut().clear();
                me.changed();
            }
        });
    }

    fn selected_protocol(&self) -> Protocol {
        Protocol::ALL
            .get(self.protocol.selected() as usize)
            .copied()
            .unwrap_or(Protocol::Sftp)
    }

    fn selected_auth(&self) -> AuthMethod {
        auth_choices(self.selected_protocol())
            .get(self.auth.selected() as usize)
            .cloned()
            .unwrap_or_default()
    }

    /// Show the rows the protocol uses, and offer its sign-in methods.
    fn protocol_changed(&self, user_changed: bool) {
        let p = self.selected_protocol();
        let current_auth = if user_changed { self.selected_auth() } else { self.site.borrow().auth.clone() };
        let choices = auth_choices(p);
        let labels: Vec<String> = choices.iter().map(auth_label).collect();
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.auth.set_model(Some(&gtk::StringList::new(&refs)));
        self.auth.set_selected(choices.iter().position(|a| *a == current_auth).unwrap_or(0) as u32);
        self.auth.set_visible(choices.len() > 1);
        if user_changed {
            // The port follows the protocol unless it was set by hand.
            let old_default = Protocol::ALL.iter().any(|q| f64::from(q.default_port()) == self.port.value());
            if old_default {
                self.port.set_value(f64::from(p.default_port()));
            }
        }
        self.ftp_group.set_visible(p.is_ftp());
        self.tls_group.set_visible(p.is_secure() && p != Protocol::Sftp);
        self.dav_group.set_visible(matches!(p, Protocol::WebDav | Protocol::WebDavs));
        self.s3_group.set_visible(p == Protocol::S3);
        self.host.set_title(&if p == Protocol::S3 { i18n("Endpoint") } else { i18n("Server") });
        self.user.set_title(&if p == Protocol::S3 { i18n("Access Key ID") } else { i18n("User Name") });
        self.auth_changed();
    }

    fn auth_changed(&self) {
        let p = self.selected_protocol();
        let a = self.selected_auth();
        self.key_row.set_visible(a == AuthMethod::KeyFile);
        self.secret.set_visible(matches!(a, AuthMethod::Password | AuthMethod::KeyFile));
        self.user.set_sensitive(a != AuthMethod::Anonymous);
        self.secret.set_title(&match (p, &a) {
            (Protocol::S3, _) => i18n("Secret Access Key"),
            (_, AuthMethod::KeyFile) => i18n("Key Passphrase"),
            _ => i18n("Password"),
        });
    }

    fn load_secret(self: &Rc<Self>) {
        let site = self.site.borrow().clone();
        if site.id.is_empty() {
            return;
        }
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let secret = crate::runtime::run(async move { crate::session::load_secret(&site).await }).await;
            if let (Some(me), Some(s)) = (me.upgrade(), secret) {
                if !me.secret_dirty.get() {
                    me.secret.set_text(&s);
                    me.secret_dirty.set(false);
                }
            }
        });
    }

    pub fn connect_change(&self, f: impl Fn(bool) + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(f));
        self.changed();
    }

    /// Mark the swatch of the site's color; a color off the palette fills
    /// the custom swatch.
    fn mark_swatch(&self) {
        let color = self.color.borrow().to_lowercase();
        let check = || {
            let i = gtk::Image::from_icon_name("object-select-symbolic");
            i.add_css_class("swatch-check");
            i
        };
        let mut on_palette = false;
        for (c, b) in self.swatches.borrow().iter() {
            if *c == color {
                on_palette = true;
                b.set_child(Some(&check()));
            } else {
                b.set_child(gtk::Widget::NONE);
            }
        }
        if on_palette {
            self.custom.remove_css_class("chosen");
            self.custom.set_child(gtk::Widget::NONE);
        } else {
            custom_swatch_css(&color);
            self.custom.add_css_class("chosen");
            self.custom.set_child(Some(&check()));
        }
    }

    fn changed(&self) {
        self.mark_swatch();
        let site = self.collect().0;
        let face = crate::ui::disc::Face::of(&site);
        self.preview.set_child(Some(&crate::ui::disc::picture(&face, &site.color, 72, false)));
        self.emoji_row.set_subtitle(&if site.emoji.is_empty() { i18n("None") } else { site.emoji.clone() });
        self.picture_row
            .set_subtitle(&if site.picture.is_empty() { i18n("None") } else { i18n("Chosen") });
        self.key_row.set_subtitle(&if site.key_path.is_empty() { i18n("None chosen") } else { site.key_path.clone() });
        self.local_row.set_subtitle(&if site.local_path.is_empty() {
            i18n("Stays where it is")
        } else {
            site.local_path.clone()
        });
        let cb = self.on_change.borrow().clone();
        if let Some(cb) = cb {
            cb(self.valid());
        }
    }

    /// Whether the form can be saved.
    pub fn valid(&self) -> bool {
        let host = self.host.text();
        !host.trim().is_empty() && !host.contains(' ')
    }

    /// The site as the form has it, and the secret when it was changed.
    pub fn collect(&self) -> (Site, Option<String>) {
        let mut s = self.site.borrow().clone();
        let p = self.selected_protocol();
        s.name = self.name.text().trim().to_string();
        s.protocol = p;
        // "ftp://host" pasted whole: the scheme goes.
        let host = self.host.text().trim().to_string();
        s.host = host
            .split_once("://")
            .filter(|_| !host.starts_with("http://"))
            .map(|(_, h)| h.trim_end_matches('/').to_string())
            .unwrap_or(host);
        let port = self.port.value() as u16;
        s.port = if port == p.default_port() { 0 } else { port };
        s.user = self.user.text().trim().to_string();
        s.auth = self.selected_auth();
        s.key_path = self.key_path.borrow().clone();
        s.remote_path = self.remote_path.text().trim().to_string();
        s.local_path = self.local_path.borrow().clone();
        s.ftp_mode = if self.passive.is_active() { FtpMode::Passive } else { FtpMode::Active };
        s.verify_tls = self.verify.is_active();
        s.base_path = self.base_path.text().trim().to_string();
        s.region = self.region.text().trim().to_string();
        s.path_style = self.path_style.is_active();
        s.color = self.color.borrow().clone();
        s.emoji = self.emoji.borrow().clone();
        s.picture = self.picture.borrow().clone();
        let secret = self.secret_dirty.get().then(|| self.secret.text().to_string());
        (s, secret)
    }

    /// Connect with what the form holds, and say how it went.
    fn test(self: &Rc<Self>) {
        let (site, _) = self.collect();
        let secret = self.secret.text().to_string();
        self.test_row.set_subtitle(&i18n("Connecting…"));
        self.test_row.set_sensitive(false);
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = crate::runtime::run(async move {
                let spec = site.spec((!secret.is_empty()).then_some(secret));
                let console = crate::console::Console::new(i18n_f("{site}, test", &[("site", &site.display_name())]));
                match crate::remote::connect(&spec, console, crate::runtime::UiPrompter::shared()).await {
                    Ok(mut b) => {
                        let r = b.home().await;
                        b.disconnect().await;
                        r
                    }
                    Err(e) => Err(e),
                }
            })
            .await;
            let Some(me) = me.upgrade() else { return };
            me.test_row.set_sensitive(true);
            match result {
                Ok(home) => {
                    me.test_row.set_subtitle(&i18n_f("Connected. The server starts in {path}.", &[("path", &home)]));
                    me.test_row.remove_css_class("error");
                }
                Err(e) => {
                    me.test_row.set_subtitle(&e.message);
                    me.test_row.add_css_class("error");
                }
            }
        });
    }
}

/// The editor in a dialog: Cancel and Save in its header.
pub fn open_dialog(win: &Rc<Win>, site: Site, is_new: bool) {
    let form = SiteForm::new(site);
    let dialog = adw::Dialog::new();
    dialog.set_title(&if is_new { i18n("New Site") } else { i18n("Edit Site") });
    dialog.set_content_width(560);
    dialog.set_content_height(760);
    let header = adw::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    header.set_show_start_title_buttons(false);
    let cancel = gtk::Button::with_label(&i18n("Cancel"));
    let save = gtk::Button::with_label(&if is_new { i18n("Add") } else { i18n("Save") });
    save.add_css_class("suggested-action");
    header.pack_start(&cancel);
    header.pack_end(&save);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&form.page));
    dialog.set_child(Some(&view));
    let s = save.clone();
    form.connect_change(move |ok| s.set_sensitive(ok));
    // Weak references: the buttons live in the dialog, and the form's page
    // in the dialog too; strong ones would keep both forever.
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    let (d, w, f) = (dialog.downgrade(), Rc::downgrade(win), Rc::downgrade(&form));
    save.connect_clicked(move |_| {
        let (Some(d), Some(f)) = (d.upgrade(), f.upgrade()) else { return };
        if !f.valid() {
            return;
        }
        let (site, secret) = f.collect();
        if let Some(w) = w.upgrade() {
            w.save_site(site, secret);
        }
        d.close();
    });
    // The dialog holds the form until it closes, then lets it go.
    let keep = std::cell::RefCell::new(Some(form));
    dialog.connect_closed(move |_| {
        keep.borrow_mut().take();
    });
    dialog.set_default_widget(Some(&save));
    dialog.present(Some(&win.window));
}

/// The custom swatch's fill: one provider for the app, rewritten with the
/// color of the site being edited.
fn custom_swatch_css(color: &str) {
    thread_local! {
        static PROVIDER: gtk::CssProvider = {
            let p = gtk::CssProvider::new();
            if let Some(d) = gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&d, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
            }
            p
        };
    }
    // Only a parsed color goes into the style sheet.
    let Ok(c) = gtk::gdk::RGBA::parse(color) else { return };
    PROVIDER.with(|p| p.load_from_string(&format!("button.swatch-custom.chosen {{ background: {c}; }}")));
}
