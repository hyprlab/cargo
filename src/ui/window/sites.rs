//! Adding, editing, ordering and removing the rail's sites.

use std::rc::Rc;

use gtk::glib;

use super::Win;
use crate::i18n::{i18n, i18n_f};
use crate::sites::Site;

impl Win {
    /// Save the sites and tell everything showing them.
    pub fn sites_changed(&self) {
        crate::sites::save(&self.sites.borrow());
        self.rebuild_rail();
        self.update_title();
        let cbs: Vec<_> = self.on_sites_changed.borrow().clone();
        for cb in cbs {
            cb();
        }
    }

    /// Store an edited or new site, and its secret when one was typed.
    pub fn save_site(self: &Rc<Self>, site: Site, secret: Option<String>) {
        let id = site.id.clone();
        let changed_connection = {
            let mut sites = self.sites.borrow_mut();
            match sites.iter_mut().find(|s| s.id == id) {
                Some(s) => {
                    let differs = s.host != site.host
                        || s.port != site.port
                        || s.user != site.user
                        || s.protocol != site.protocol
                        || s.auth != site.auth
                        || s.key_path != site.key_path
                        || s.base_path != site.base_path
                        || s.region != site.region
                        || s.path_style != site.path_style
                        || s.verify_tls != site.verify_tls
                        || s.ftp_mode != site.ftp_mode;
                    *s = site.clone();
                    differs
                }
                None => {
                    sites.push(site.clone());
                    false
                }
            }
        };
        if let Some(secret) = secret {
            let sid = id.clone();
            crate::runtime::spawn(async move {
                let _ = tokio::task::spawn_blocking(move || crate::secrets::store(&sid, &secret)).await;
            });
        }
        crate::transfer::pool::forget(&id);
        // Pictures chosen and replaced, or chosen and cleared, go.
        crate::ui::disc::forget_pictures(&id, &site.picture);
        self.sites_changed();
        // A site connected under its old address is reconnected under the new.
        if changed_connection && self.conns.borrow().contains_key(&id) {
            let sides = self.sides_showing(&id);
            self.disconnect(&id);
            if sides.is_empty() {
                self.pick_site(&id);
            }
            for side in sides {
                self.open_site(&id, side);
            }
        }
    }

    pub fn add_site_dialog(self: &Rc<Self>) {
        let site = Site::new(&self.sites.borrow());
        crate::ui::editor::open_dialog(self, site, true);
    }

    pub fn edit_site_dialog(self: &Rc<Self>, id: &str) {
        if let Some(site) = self.site(id) {
            crate::ui::editor::open_dialog(self, site, false);
        }
    }

    pub fn duplicate_site(self: &Rc<Self>, id: &str) {
        let Some(mut copy) = self.site(id) else { return };
        let old = copy.id.clone();
        copy.id = crate::sites::new_id();
        // A copy of its own: removing either site removes its picture.
        if !copy.picture.is_empty() {
            copy.picture = crate::ui::disc::store_picture(&copy.id, std::path::Path::new(&copy.picture))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        copy.name = i18n_f("{name} (Copy)", &[("name", &copy.display_name())]);
        let pos = self.sites.borrow().iter().position(|s| s.id == old).map_or(0, |p| p + 1);
        self.sites.borrow_mut().insert(pos, copy.clone());
        let new_id = copy.id.clone();
        crate::runtime::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(secret) = crate::secrets::load(&old) {
                    crate::secrets::store(&new_id, &secret);
                }
            })
            .await;
        });
        self.sites_changed();
    }

    pub fn move_site(&self, id: &str, delta: i32) {
        {
            let mut sites = self.sites.borrow_mut();
            let Some(pos) = sites.iter().position(|s| s.id == id) else { return };
            let to = pos as i32 + delta;
            if to < 0 || to as usize >= sites.len() {
                return;
            }
            sites.swap(pos, to as usize);
        }
        self.sites_changed();
    }

    /// Move a site to the gap before the site at `gap`, or to the end.
    pub fn reorder_site(&self, id: &str, gap: usize) {
        let moved = {
            let mut sites = self.sites.borrow_mut();
            sites
                .iter()
                .position(|s| s.id == id)
                .is_some_and(|from| crate::sites::move_to_gap(&mut sites, from, gap))
        };
        if moved {
            self.sites_changed();
        }
    }

    pub fn remove_site_confirm(self: &Rc<Self>, id: &str) {
        let Some(site) = self.site(id) else { return };
        let me = self.clone();
        let id = id.to_string();
        glib::spawn_future_local(async move {
            let ok = crate::ui::dialogs::confirm(
                &i18n_f("Remove {site}?", &[("site", &site.display_name())]),
                &i18n("The site and its saved password are removed. Nothing on the server changes."),
                &i18n("Remove"),
                true,
            )
            .await;
            if ok {
                me.remove_site(&id);
            }
        });
    }

    pub fn remove_site(self: &Rc<Self>, id: &str) {
        self.disconnect(id);
        crate::ui::disc::forget_pictures(id, "");
        self.sites.borrow_mut().retain(|s| s.id != id);
        let sid = id.to_string();
        crate::runtime::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || crate::secrets::remove(&sid)).await;
        });
        self.sites_changed();
    }

    /// Show a Quick Connect site in the rail and connect to it.
    pub fn add_transient(self: &Rc<Self>, site: Site) {
        let id = site.id.clone();
        self.sites.borrow_mut().push(site);
        self.rebuild_rail();
        self.pick_site(&id);
    }

    /// A Quick Connect site goes when its connection does.
    pub fn drop_transient(&self, id: &str) {
        let was = self.sites.borrow().iter().any(|s| s.id == id && s.transient);
        if was {
            self.sites.borrow_mut().retain(|s| s.id != id);
            self.rebuild_rail();
        }
    }

    /// Keep a Quick Connect site: open the editor on it.
    pub fn save_transient(self: &Rc<Self>, id: &str) {
        let Some(mut site) = self.site(id) else { return };
        site.transient = false;
        crate::ui::editor::open_dialog(self, site, true);
    }
}
