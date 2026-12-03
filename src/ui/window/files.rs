//! Moving files between the panes, opening a server file in an editor, and
//! a terminal on an SSH site.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::Win;
use crate::i18n::i18n_f;
use crate::remote::Entry;
use crate::transfer::{self, Direction, Item, Request};
use crate::ui::pane::Side;

impl Win {
    /// Send the selection of `side` to the other pane's folder.
    pub fn transfer_selection(self: &Rc<Self>, side: Side) {
        let Some(site) = self.current_site() else { return };
        if !self.remote.is_connected() {
            return;
        }
        let pane = self.pane(side);
        let sel = pane.selected();
        if sel.is_empty() {
            return;
        }
        let items: Vec<Item> = sel
            .iter()
            .map(|e| Item {
                local: std::path::PathBuf::from(self.local.path_of(&e.name)),
                remote: self.remote.path_of(&e.name),
                is_dir: e.is_dir,
            })
            .collect();
        let dir = if side == Side::Local { Direction::Upload } else { Direction::Download };
        transfer::enqueue(Request::copy(&site, dir, items));
    }

    /// Upload files dropped on the server pane.
    pub fn upload_paths(self: &Rc<Self>, paths: Vec<std::path::PathBuf>) {
        let Some(site) = self.current_site() else { return };
        let items: Vec<Item> = paths
            .into_iter()
            .filter_map(|p| {
                let name = p.file_name()?.to_string_lossy().into_owned();
                Some(Item { is_dir: p.is_dir(), remote: self.remote.path_of(&name), local: p })
            })
            .collect();
        if !items.is_empty() {
            transfer::enqueue(Request::copy(&site, Direction::Upload, items));
        }
    }

    pub fn set_drag(&self, side: Side, entries: Vec<Entry>) {
        let dir = self.pane(side).cwd();
        *self.drag.borrow_mut() = Some((side, entries, dir));
    }

    pub fn drag_from(&self) -> Option<Side> {
        self.drag.borrow().as_ref().map(|(s, _, _)| *s)
    }

    /// Download what was dragged from the server pane into this computer's
    /// folder.
    pub fn transfer_drag(self: &Rc<Self>) {
        let Some((Side::Remote, entries, dir)) = self.drag.borrow_mut().take() else { return };
        let Some(site) = self.current_site() else { return };
        let items: Vec<Item> = entries
            .iter()
            .map(|e| Item {
                local: std::path::PathBuf::from(self.local.path_of(&e.name)),
                remote: crate::remote::path::join(&dir, &e.name),
                is_dir: e.is_dir,
            })
            .collect();
        transfer::enqueue(Request::copy(&site, Direction::Download, items));
    }

    /// A file was double-clicked (or Enter pressed on it).
    pub fn activate_file(self: &Rc<Self>, side: Side, entry: Entry) {
        match side {
            Side::Local => self.local.open_selected(),
            Side::Remote => match crate::config::get().remote_double_click {
                crate::config::DoubleClick::Download => self.transfer_selection(Side::Remote),
                crate::config::DoubleClick::Edit => self.edit_remote(entry),
                crate::config::DoubleClick::Nothing => {}
            },
        }
    }

    /// Sign in to an SFTP site with ssh in the desktop's terminal, in the
    /// folder the server pane shows when it shows that site.
    pub(super) fn open_terminal(&self, id: &str) {
        let Some(site) = self.site(id) else { return };
        let quote = |s: &str| glib::shell_quote(s).to_string_lossy().into_owned();
        let mut cmd = String::from("ssh");
        if site.port != 0 && site.port != 22 {
            cmd.push_str(&format!(" -p {}", site.port));
        }
        if site.auth == crate::remote::AuthMethod::KeyFile && !site.key_path.is_empty() {
            cmd.push_str(&format!(" -i {}", quote(&crate::sites::expand_home(&site.key_path))));
        }
        let target = if site.user.is_empty() { site.host.clone() } else { format!("{}@{}", site.user, site.host) };
        let showing = self.current.borrow().as_deref() == Some(id);
        let dir = if showing { self.remote.cwd() } else { site.remote_path.clone() };
        if dir.is_empty() {
            cmd.push_str(&format!(" {}", quote(&target)));
        } else {
            let remote_cmd = format!("cd {} && exec $SHELL -l", quote(&dir));
            cmd.push_str(&format!(" -t {} {}", quote(&target), quote(&remote_cmd)));
        }
        match gio::AppInfo::create_from_commandline(&cmd, Some("ssh"), gio::AppInfoCreateFlags::NEEDS_TERMINAL) {
            Ok(app) => {
                if let Err(e) = app.launch(&[], gio::AppLaunchContext::NONE) {
                    self.report_error(&i18n_f("Could not open a terminal: {reason}", &[("reason", &e.to_string())]));
                }
            }
            Err(e) => self.report_error(&i18n_f("Could not open a terminal: {reason}", &[("reason", &e.to_string())])),
        }
    }

    pub fn edit_remote(self: &Rc<Self>, entry: Entry) {
        if entry.is_dir {
            return;
        }
        let Some(site) = self.current_site() else { return };
        let path = self.remote.path_of(&entry.name);
        crate::ui::edit::open(self, site, path, entry);
    }
}
