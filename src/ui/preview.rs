//! Previews with Sushi, the GNOME previewer Files opens with the space bar.
//! It is driven over D-Bus. A server file is downloaded to the cache first,
//! through the transfer queue like a file opened for editing, since Sushi
//! reads only local files.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use gtk::prelude::*;
use gtk::{gio, glib};
use tokio::sync::oneshot;

use crate::config::ConflictPolicy;
use crate::i18n::{i18n, i18n_f};
use crate::remote::Entry;
use crate::transfer::{self, Direction, Item, Request};
use crate::ui::pane::Pane;

const NAME: &str = "org.gnome.NautilusPreviewer";
const PATH: &str = "/org/gnome/NautilusPreviewer";
const IFACE: &str = "org.gnome.NautilusPreviewer2";

/// GtkDirectionType, as Sushi's SelectionEvent sends it.
const DIR_UP: u32 = 2;
const DIR_DOWN: u32 = 3;

#[derive(Default)]
struct State {
    subscribed: bool,
    /// The window's exported handle, so Sushi opens as its child.
    handle: Option<(glib::WeakRef<gtk::Window>, String)>,
    /// The pane and the file Sushi shows for us, while it does.
    shown: Option<(Weak<Pane>, String)>,
    /// Bumped by each request, so a download that lands late is dropped.
    seq: u64,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Where a server file is kept while it is previewed.
fn cache_root() -> PathBuf {
    crate::paths::cache_dir().join("preview")
}

/// Remove what earlier runs left in the cache, off the main thread.
pub fn clear_cache() {
    let root = cache_root();
    std::thread::spawn(move || {
        let _ = std::fs::remove_dir_all(root);
    });
}

/// The space bar on `pane`: preview the selected file, or close the
/// preview when it already shows that file.
pub fn toggle(pane: &Rc<Pane>) -> bool {
    let Some(entry) = pane.selected().into_iter().next() else { return false };
    let key = pane.path_of(&entry.name);
    let showing = STATE.with(|s| {
        s.borrow()
            .shown
            .as_ref()
            .is_some_and(|(p, k)| p.as_ptr() == Rc::as_ptr(pane) && *k == key)
    });
    if showing {
        close();
        return true;
    }
    if !pane.is_local() && entry.is_dir {
        return false;
    }
    show(pane, entry);
    true
}

fn close() {
    STATE.with(|s| s.borrow_mut().shown = None);
    if let Some(conn) = connection() {
        conn.call(Some(NAME), PATH, IFACE, "Close", None, None, gio::DBusCallFlags::NONE, -1, gio::Cancellable::NONE, |_| {});
    }
}

fn connection() -> Option<gio::DBusConnection> {
    gio::Application::default()?.dbus_connection()
}

/// Show `entry` of `pane` in Sushi, fetching it first from a server.
fn show(pane: &Rc<Pane>, entry: Entry) {
    let seq = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.seq += 1;
        s.seq
    });
    let key = pane.path_of(&entry.name);
    let pane = pane.clone();
    glib::spawn_future_local(async move {
        let local = if pane.is_local() {
            PathBuf::from(&key)
        } else {
            match fetch(&pane, &key, &entry).await {
                Some(p) => p,
                None => return,
            }
        };
        if STATE.with(|s| s.borrow().seq) != seq {
            return;
        }
        let Some(win) = pane.win.borrow().upgrade() else { return };
        let window: gtk::Window = win.window.clone().upcast();
        match call_show(&window, &local).await {
            Ok(()) => STATE.with(|s| s.borrow_mut().shown = Some((Rc::downgrade(&pane), key))),
            Err(e) => win.report_error(&e),
        }
    });
}

/// Download a server file into the cache, unless the copy there is
/// already this version of it.
async fn fetch(pane: &Rc<Pane>, remote: &str, entry: &Entry) -> Option<PathBuf> {
    let win = pane.win.borrow().upgrade()?;
    let site = pane.site_id().and_then(|id| win.site(&id))?;
    let local = cache_root().join(&site.id).join(remote.trim_start_matches('/'));
    if is_current(&local, entry) {
        return Some(local);
    }
    if let Some(dir) = local.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            win.report_error(&e.to_string());
            return None;
        }
    }
    let (tx, rx) = oneshot::channel();
    let mut req = Request::copy(
        &site,
        Direction::Download,
        vec![Item { local: local.clone(), remote: remote.to_string(), is_dir: false }],
    );
    req.policy = Some(ConflictPolicy::Overwrite);
    req.done = Some(Arc::new(Mutex::new(Some(tx))));
    transfer::enqueue(req);
    win.set_busy(&i18n_f("Opening “{name}”", &[("name", &entry.name)]));
    let ok = rx.await.unwrap_or(false);
    win.clear_busy();
    ok.then_some(local)
}

/// Whether the cached copy has the server file's size and is no older.
fn is_current(local: &Path, entry: &Entry) -> bool {
    let Ok(meta) = std::fs::metadata(local) else { return false };
    let size_ok = entry.size.is_none_or(|s| s == meta.len());
    let time_ok = match (entry.modified, meta.modified()) {
        (Some(remote), Ok(t)) => t
            .duration_since(std::time::UNIX_EPOCH)
            .is_ok_and(|d| d.as_secs() as i64 >= remote),
        _ => false,
    };
    size_ok && time_ok
}

async fn call_show(window: &gtk::Window, local: &Path) -> Result<(), String> {
    let conn = connection().ok_or_else(|| i18n("The session bus is not available."))?;
    subscribe(&conn);
    let uri = gio::File::for_path(local).uri().to_string();
    let handle = parent_handle(window).await;
    // An activation token lets the compositor give Sushi the focus.
    let token = WidgetExt::display(window)
        .app_launch_context()
        .startup_notify_id(None::<&gio::AppInfo>, &[])
        .map(|t| t.to_string())
        .unwrap_or_default();
    let call = |args: glib::Variant| {
        conn.call_future(Some(NAME), PATH, IFACE, "ShowFile", Some(&args), None, gio::DBusCallFlags::NONE, -1)
    };
    let mut result = call((&uri, &handle, false, &token).to_variant()).await;
    // Sushi before 47 takes no activation token.
    if let Err(e) = &result {
        if e.matches(gio::DBusError::InvalidArgs) || e.matches(gio::DBusError::UnknownMethod) {
            result = call((&uri, &handle, false).to_variant()).await;
        }
    }
    result.map(|_| ()).map_err(|e| {
        tracing::debug!("ShowFile: {e}");
        if e.matches(gio::DBusError::ServiceUnknown) || e.matches(gio::DBusError::NameHasNoOwner) {
            i18n("Previews need Sushi, the GNOME file previewer.")
        } else {
            i18n_f("Could not show a preview: {reason}", &[("reason", e.message())])
        }
    })
}

/// The handle Sushi sets itself as a child of: on Wayland an exported
/// xdg-foreign handle, kept for the window's life. Elsewhere none, and
/// Sushi opens as a window of its own.
async fn parent_handle(window: &gtk::Window) -> String {
    let cached = STATE.with(|s| {
        s.borrow()
            .handle
            .as_ref()
            .filter(|(w, _)| w.upgrade().as_ref() == Some(window))
            .map(|(_, h)| h.clone())
    });
    if let Some(h) = cached {
        return h;
    }
    let Some(top) = window.surface().and_downcast::<gdk_wayland::WaylandToplevel>() else {
        return String::new();
    };
    let (tx, rx) = futures::channel::oneshot::channel();
    let tx = RefCell::new(Some(tx));
    let started = top.export_handle(move |_, r| {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(r.map(|h| h.to_string()).ok());
        }
    });
    if !started {
        return String::new();
    }
    let Some(h) = rx.await.ok().flatten() else { return String::new() };
    let handle = format!("wayland:{h}");
    STATE.with(|s| s.borrow_mut().handle = Some((window.downgrade(), handle.clone())));
    handle
}

/// Follow Sushi: its arrow keys move the selection, F2 and Delete rename
/// and delete, and it closing or showing another app's file ends ours.
fn subscribe(conn: &gio::DBusConnection) {
    if STATE.with(|s| std::mem::replace(&mut s.borrow_mut().subscribed, true)) {
        return;
    }
    conn.signal_subscribe(Some(NAME), Some(IFACE), None, Some(PATH), None, gio::DBusSignalFlags::NONE, |_, _, _, _, signal, args| {
        on_signal(signal, args)
    });
    conn.signal_subscribe(
        Some(NAME),
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some(PATH),
        Some(IFACE),
        gio::DBusSignalFlags::NONE,
        |_, _, _, _, _, args| on_properties(args),
    );
}

fn shown_pane() -> Option<Rc<Pane>> {
    STATE.with(|s| s.borrow().shown.as_ref().and_then(|(p, _)| p.upgrade()))
}

fn on_signal(signal: &str, args: &glib::Variant) {
    let Some(pane) = shown_pane() else { return };
    match signal {
        "SelectionEvent" => {
            let Some((dir,)) = args.get::<(u32,)>() else { return };
            let step = match dir {
                DIR_UP => -1,
                DIR_DOWN => 1,
                _ => return,
            };
            if let Some(entry) = pane.select_neighbor(step, !pane.is_local()) {
                show(&pane, entry);
            }
        }
        // Sushi has closed its window by now.
        "Rename" => {
            STATE.with(|s| s.borrow_mut().shown = None);
            pane.rename();
        }
        "Trash" => {
            STATE.with(|s| s.borrow_mut().shown = None);
            pane.delete();
        }
        _ => {}
    }
}

fn on_properties(args: &glib::Variant) {
    let Some((_, changed, _)) = args.get::<(String, glib::VariantDict, Vec<String>)>() else { return };
    let closed = changed.lookup::<bool>("Visible").ok().flatten() == Some(false);
    let ours = STATE.with(|s| s.borrow().handle.as_ref().map(|(_, h)| h.clone())).unwrap_or_default();
    let taken = changed.lookup::<String>("ParentHandle").ok().flatten().is_some_and(|h| h != ours);
    if closed || taken {
        STATE.with(|s| s.borrow_mut().shown = None);
    }
}
