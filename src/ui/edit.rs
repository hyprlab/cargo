//! Editing a file on the server: it is downloaded to the cache, opened in
//! the editor, and sent back each time the editor saves it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gio, glib};
use tokio::sync::oneshot;

use crate::config::ConflictPolicy;
use crate::i18n::{i18n, i18n_f};
use crate::remote::Entry;
use crate::sites::Site;
use crate::transfer::{self, Direction, Item, Request};
use crate::ui::window::Win;

struct Watch {
    _monitor: gio::FileMonitor,
    /// A save waiting for the editor to finish writing.
    pending: Option<glib::SourceId>,
}

thread_local! {
    static WATCHES: RefCell<HashMap<PathBuf, Watch>> = RefCell::new(HashMap::new());
}

/// Where a server file is kept while it is edited.
fn cache_path(site: &Site, remote: &str) -> PathBuf {
    let rel = remote.trim_start_matches('/');
    crate::paths::cache_dir().join("edit").join(&site.id).join(rel)
}

fn request(site: &Site, direction: Direction, local: PathBuf, remote: String) -> (Request, oneshot::Receiver<bool>) {
    let (tx, rx) = oneshot::channel();
    let mut req = Request::copy(site, direction, vec![Item { local, remote, is_dir: false }]);
    req.policy = Some(ConflictPolicy::Overwrite);
    req.done = Some(Arc::new(Mutex::new(Some(tx))));
    (req, rx)
}

pub fn open(win: &Rc<Win>, site: Site, remote: String, entry: Entry) {
    let local = cache_path(&site, &remote);
    if let Some(dir) = local.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            win.report_error(&e.to_string());
            return;
        }
    }
    let (req, rx) = request(&site, Direction::Download, local.clone(), remote.clone());
    transfer::enqueue(req);
    win.set_busy(&i18n_f("Opening “{name}”", &[("name", &entry.name)]));
    let w = Rc::downgrade(win);
    glib::spawn_future_local(async move {
        let ok = rx.await.unwrap_or(false);
        let Some(win) = w.upgrade() else { return };
        win.clear_busy();
        if !ok {
            return;
        }
        launch(&local);
        watch(&win, site, local, remote, entry.name);
    });
}

fn launch(path: &std::path::Path) {
    let file = gio::File::for_path(path);
    let command = crate::config::get().editor_command;
    if !command.trim().is_empty() {
        match gio::AppInfo::create_from_commandline(&command, None, gio::AppInfoCreateFlags::NONE) {
            Ok(app) => {
                if let Err(e) = app.launch(&[file], gio::AppLaunchContext::NONE) {
                    tracing::warn!("editor command: {e}");
                }
                return;
            }
            Err(e) => tracing::warn!("editor command: {e}"),
        }
    }
    let launcher = gtk::FileLauncher::new(Some(&file));
    launcher.set_always_ask(false);
    launcher.launch(crate::ui::active_window().as_ref(), gio::Cancellable::NONE, |r| {
        if let Err(e) = r {
            tracing::warn!("open in editor: {e}");
        }
    });
}

/// Send the file back whenever it is saved, until the app quits.
fn watch(win: &Rc<Win>, site: Site, local: PathBuf, remote: String, name: String) {
    let file = gio::File::for_path(&local);
    let monitor = match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
        Ok(m) => m,
        Err(e) => {
            win.report_error(&e.to_string());
            return;
        }
    };
    let w = Rc::downgrade(win);
    let key = local.clone();
    monitor.connect_changed(move |_, _, _, event| {
        if !matches!(
            event,
            gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Created | gio::FileMonitorEvent::MovedIn | gio::FileMonitorEvent::Renamed
        ) {
            return;
        }
        if !crate::config::get().upload_on_save {
            return;
        }
        // Editors save in bursts (a temporary file, a rename, a touch):
        // one upload after it settles.
        let (site, local, remote, name, w) = (site.clone(), key.clone(), remote.clone(), name.clone(), w.clone());
        WATCHES.with(|ws| {
            let mut ws = ws.borrow_mut();
            let Some(watch) = ws.get_mut(&local) else { return };
            if let Some(id) = watch.pending.take() {
                id.remove();
            }
            let l2 = local.clone();
            watch.pending = Some(glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
                WATCHES.with(|ws| {
                    if let Some(watch) = ws.borrow_mut().get_mut(&l2) {
                        watch.pending = None;
                    }
                });
                upload(w, site, local, remote, name);
            }));
        });
    });
    WATCHES.with(|ws| {
        ws.borrow_mut().insert(local, Watch { _monitor: monitor, pending: None });
    });
    win.set_status_note(&i18n("Changes saved in the editor are sent to the server."));
}

fn upload(w: std::rc::Weak<Win>, site: Site, local: PathBuf, remote: String, name: String) {
    if !local.exists() {
        return;
    }
    let (req, rx) = request(&site, Direction::Upload, local, remote);
    transfer::enqueue(req);
    glib::spawn_future_local(async move {
        let ok = rx.await.unwrap_or(false);
        let error = (!ok).then(|| i18n("The upload did not finish."));
        crate::runtime::emit(crate::runtime::UiEvent::EditSynced { name, error });
        let _ = w;
    });
}
