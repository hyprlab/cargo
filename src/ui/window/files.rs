//! Moving files between the panes, opening a server file in an editor, and
//! a terminal on an SSH site.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::Win;
use crate::i18n::i18n_f;
use crate::remote::Entry;
use crate::transfer::{self, Direction, Item, RelayItem, Request};
use crate::ui::pane::Side;

impl Win {
    /// Copy `entries`, from the folder `from_dir` of the pane `from`, into
    /// the other pane's folder `into`, or the one it shows: an upload, a
    /// download, or a copy from one server to the other.
    fn copy_entries(self: &Rc<Self>, from: Side, entries: &[Entry], from_dir: &str, into: Option<String>) {
        if entries.is_empty() {
            return;
        }
        let (src, dst) = (self.pane(from), self.pane(from.other()));
        let into = into.unwrap_or_else(|| dst.shown_dir());
        let site = |id: Option<String>| id.and_then(|id| self.site(&id));
        let req = match (src.is_local(), site(src.site_id()), dst.is_local(), site(dst.site_id())) {
            (true, _, _, Some(to)) => {
                let items = entries
                    .iter()
                    .map(|e| Item {
                        local: std::path::Path::new(from_dir).join(&e.name),
                        remote: crate::remote::path::join(&into, &e.name),
                        is_dir: e.is_dir,
                    })
                    .collect();
                Request::copy(&to, Direction::Upload, items)
            }
            (_, Some(from_site), true, _) => {
                let items = entries
                    .iter()
                    .map(|e| Item {
                        local: std::path::Path::new(&into).join(&e.name),
                        remote: crate::remote::path::join(from_dir, &e.name),
                        is_dir: e.is_dir,
                    })
                    .collect();
                Request::copy(&from_site, Direction::Download, items)
            }
            (_, Some(from_site), _, Some(to)) => {
                let items = entries
                    .iter()
                    .map(|e| RelayItem {
                        from: crate::remote::path::join(from_dir, &e.name),
                        to: crate::remote::path::join(&into, &e.name),
                        is_dir: e.is_dir,
                    })
                    .collect();
                Request::relay(&from_site, &to, items)
            }
            _ => return,
        };
        transfer::enqueue(req);
    }

    /// Send the selection of `side` to the other pane's folder.
    pub fn transfer_selection(self: &Rc<Self>, side: Side) {
        let pane = self.pane(side);
        let sel = pane.selected();
        self.copy_entries(side, &sel, &pane.shown_dir(), None);
    }

    /// Upload files dropped on a server pane, into its folder `into` or the
    /// one it shows.
    pub fn upload_paths(self: &Rc<Self>, side: Side, paths: Vec<std::path::PathBuf>, into: Option<String>) {
        let pane = self.pane(side);
        let Some(site) = pane.site_id().and_then(|id| self.site(&id)) else { return };
        let into = into.unwrap_or_else(|| pane.shown_dir());
        let items: Vec<Item> = paths
            .into_iter()
            .filter_map(|p| {
                let name = p.file_name()?.to_string_lossy().into_owned();
                Some(Item { is_dir: p.is_dir(), remote: crate::remote::path::join(&into, &name), local: p })
            })
            .collect();
        if !items.is_empty() {
            transfer::enqueue(Request::copy(&site, Direction::Upload, items));
        }
    }

    pub fn set_drag(&self, side: Side, entries: Vec<Entry>) {
        let dir = self.pane(side).shown_dir();
        *self.drag.borrow_mut() = Some((side, entries, dir));
    }

    /// The pane a drag inside the window started from.
    pub fn drag_side(&self) -> Option<Side> {
        self.drag.borrow().as_ref().map(|(side, _, _)| *side)
    }

    pub fn clear_drag(&self) {
        self.drag.borrow_mut().take();
    }

    /// Copy what was dragged from a server pane into the pane `to`, in its
    /// folder `into` or the one it shows; false when it came from that pane.
    pub fn transfer_drag(self: &Rc<Self>, to: Side, into: Option<String>) -> bool {
        let Some((from, entries, dir)) = self.drag.borrow_mut().take() else { return false };
        if from == to {
            return false;
        }
        self.copy_entries(from, &entries, &dir, into);
        true
    }

    /// A file was double-clicked (or Enter pressed on it).
    pub fn activate_file(self: &Rc<Self>, side: Side, entry: Entry) {
        let pane = self.pane(side);
        if pane.is_local() {
            pane.open_selected();
            return;
        }
        match crate::config::get().remote_double_click {
            crate::config::DoubleClick::Download => self.transfer_selection(side),
            crate::config::DoubleClick::Edit => self.edit_remote(side, entry),
            crate::config::DoubleClick::Nothing => {}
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
        let dir = match self.sides_showing(id).first() {
            Some(side) => self.pane(*side).cwd(),
            None => site.remote_path.clone(),
        };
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

    /// Open a server file of the pane `side` in an editor.
    pub fn edit_remote(self: &Rc<Self>, side: Side, entry: Entry) {
        if entry.is_dir {
            return;
        }
        let pane = self.pane(side);
        let Some(site) = pane.site_id().and_then(|id| self.site(&id)) else { return };
        let path = pane.path_of(&entry.name);
        crate::ui::edit::open(self, site, path, entry);
    }
}
