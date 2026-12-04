//! What can be done to a pane's files: the right-click menu, the pane's
//! own actions, and dragging files between the panes (or in from Files).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::{Pane, Side, Source};
use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::remote::local::LocalBackend;
use crate::remote::{Backend, Entry, Result};
use crate::runtime;
use crate::ui::dialogs;

pub fn install(pane: &Rc<Pane>) {
    let group = gio::SimpleActionGroup::new();
    let add = |name: &str, f: fn(&Rc<Pane>)| {
        let a = gio::SimpleAction::new(name, None);
        let me = Rc::downgrade(pane);
        a.connect_activate(move |_, _| {
            if let Some(me) = me.upgrade() {
                f(&me);
            }
        });
        group.add_action(&a);
    };
    add("open", |p| p.open_selected());
    add("transfer", |p| {
        if let Some(win) = p.win.borrow().upgrade() {
            win.transfer_selection(p.side);
        }
    });
    add("edit", |p| {
        if let (Some(win), Some(e)) = (p.win.borrow().upgrade(), p.selected().into_iter().next()) {
            win.edit_remote(p.side, e);
        }
    });
    add("new-folder", |p| p.new_folder());
    add("new-file", |p| p.new_file());
    add("rename", |p| p.rename());
    add("delete", |p| p.delete());
    add("info", |p| p.info());
    add("copy-path", |p| p.copy_path());
    add("show-in-files", |p| p.show_in_files());
    add("reload", |p| p.reload());
    add("filter", |p| p.toggle_filter());
    add("go-up", |p| p.go_up());
    add("select-all", |p| {
        p.selection.select_all();
    });
    let ctx = gio::SimpleAction::new("context", Some(glib::VariantTy::UINT32));
    let me = Rc::downgrade(pane);
    ctx.connect_activate(move |_, v| {
        let (Some(me), Some(pos)) = (me.upgrade(), v.and_then(|v| v.get::<u32>())) else {
            return;
        };
        if !me.selection.is_selected(pos) {
            me.selection.select_item(pos, true);
        }
        me.popup_menu(true);
    });
    group.add_action(&ctx);
    pane.root.insert_action_group("pane", Some(&group));

    // Where the last right click was, for the menu to point at; a right
    // click on no row at all opens the folder's menu.
    let at = gtk::GestureClick::new();
    at.set_button(gdk::BUTTON_SECONDARY);
    at.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = Rc::downgrade(pane);
    at.connect_pressed(move |_, _, x, y| {
        if let Some(me) = me.upgrade() {
            me.menu_at.set((x, y));
        }
    });
    pane.view.add_controller(at);
    let empty = gtk::GestureClick::new();
    empty.set_button(gdk::BUTTON_SECONDARY);
    let me = Rc::downgrade(pane);
    empty.connect_pressed(move |g, _, _, _| {
        if let Some(me) = me.upgrade() {
            g.set_state(gtk::EventSequenceState::Claimed);
            me.selection.unselect_all();
            me.popup_menu(false);
        }
    });
    pane.view.add_controller(empty);

    // A click in the blank space under the rows clears the selection, as
    // in Files. Captured first, since the list itself only answers clicks
    // on rows; a click on a row, a column heading or the scrollbar is left
    // alone.
    let blank = gtk::GestureClick::new();
    blank.set_button(gdk::BUTTON_PRIMARY);
    blank.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = Rc::downgrade(pane);
    blank.connect_pressed(move |g, _, x, y| {
        let Some(me) = me.upgrade() else { return };
        let Some(hit) = me.view.pick(x, y, gtk::PickFlags::DEFAULT) else { return };
        let mut w = Some(hit);
        while let Some(widget) = w {
            if widget == *me.view.upcast_ref::<gtk::Widget>() {
                break;
            }
            if matches!(widget.css_name().as_str(), "row" | "header" | "scrollbar") {
                return;
            }
            w = widget.parent();
        }
        let _ = g;
        me.selection.unselect_all();
    });
    pane.view.add_controller(blank);

    let keys = gtk::EventControllerKey::new();
    let me = Rc::downgrade(pane);
    keys.connect_key_pressed(move |_, key, _, mods| {
        let Some(me) = me.upgrade() else { return glib::Propagation::Proceed };
        let plain = !mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        match key {
            gdk::Key::Delete | gdk::Key::KP_Delete if plain => me.delete(),
            gdk::Key::F2 if plain => me.rename(),
            gdk::Key::BackSpace if plain => me.go_up(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    pane.view.add_controller(keys);

    pane.pathbar.menu.set_menu_model(Some(&folder_menu(pane.side == Side::Local)));
    install_dnd(pane);
}

/// The path bar's menu; `local` while the pane shows this computer.
pub(super) fn folder_menu(local: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    let first = gio::Menu::new();
    first.append(Some(&i18n("New Folder…")), Some("pane.new-folder"));
    first.append(Some(&i18n("New File…")), Some("pane.new-file"));
    first.append(Some(&i18n("Filter…")), Some("pane.filter"));
    menu.append_section(None, &first);
    let second = gio::Menu::new();
    second.append(Some(&i18n("Show Hidden Files")), Some("win.show-hidden"));
    second.append(Some(&i18n("Synchronize…")), Some("win.synchronize"));
    if local {
        second.append(Some(&i18n("Open in Files")), Some("pane.show-in-files"));
    }
    menu.append_section(None, &second);
    menu
}

impl Pane {
    fn popup_menu(self: &Rc<Self>, on_rows: bool) {
        let sel = self.selected();
        let remote = !self.is_local();
        // "Upload", "Download" or "Copy to …", by what the other pane shows.
        let copy = self.win.borrow().upgrade().and_then(|w| w.copy_label(self.side));
        use crate::ui::menu::Item;
        let mut sections: Vec<Vec<Item>> = Vec::new();
        if on_rows && !sel.is_empty() {
            let mut open = Vec::new();
            let one_file = sel.len() == 1 && !sel[0].is_dir;
            if remote {
                if let Some(label) = copy.clone() {
                    open.push(Item::new(label, "pane.transfer"));
                }
                if one_file {
                    open.push(Item::new(i18n("Open in Editor"), "pane.edit"));
                }
            } else {
                if sel.len() == 1 {
                    open.push(Item::new(i18n("Open"), "pane.open"));
                    open.push(Item::new(i18n("Open in Files"), "pane.show-in-files"));
                }
                if let Some(label) = copy {
                    open.push(Item::new(label, "pane.transfer"));
                }
            }
            sections.push(open);
            let mut change = Vec::new();
            if sel.len() == 1 {
                change.push(Item::new(i18n("Rename…"), "pane.rename"));
            }
            change.push(Item::new(
                if remote { i18n("Delete…") } else { i18n("Move to Trash") },
                "pane.delete",
            ));
            sections.push(change);
            let mut more = vec![Item::new(i18n("Copy Path"), "pane.copy-path")];
            if sel.len() == 1 {
                more.push(Item::new(
                    if remote { i18n("Info and Permissions") } else { i18n("Properties") },
                    "pane.info",
                ));
            }
            sections.push(more);
        } else {
            sections.push(vec![
                Item::new(i18n("New Folder…"), "pane.new-folder"),
                Item::new(i18n("New File…"), "pane.new-file"),
                Item::new(i18n("Reload"), "pane.reload"),
                Item::new(i18n("Select All"), "pane.select-all"),
            ]);
            sections.push(vec![
                Item::new(i18n("Copy Path"), "pane.copy-path"),
                Item::new(i18n("Show Hidden Files"), "win.show-hidden"),
            ]);
        }
        let (x, y) = self.menu_at.get();
        crate::ui::menu::popup_at(&self.view, sections, x, y);
    }

    pub fn open_selected(self: &Rc<Self>) {
        let Some(e) = self.selected().into_iter().next() else { return };
        if e.is_dir {
            let p = self.path_of(&e.name);
            self.go(&p);
        } else if self.is_local() {
            let file = gio::File::for_path(self.path_of(&e.name));
            let launcher = gtk::FileLauncher::new(Some(&file));
            launcher.launch(crate::ui::active_window().as_ref(), gio::Cancellable::NONE, |r| {
                if let Err(e) = r {
                    tracing::debug!("launch: {e}");
                }
            });
        } else if let Some(win) = self.win.borrow().upgrade() {
            win.activate_file(self.side, e);
        }
    }

    pub fn new_folder(self: &Rc<Self>) {
        if !self.is_connected() || self.cwd().is_empty() {
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            let Some(name) = dialogs::ask_name(
                &i18n("New Folder"),
                "",
                &i18n("Create"),
                &me.existing_names(),
            )
            .await
            else {
                return;
            };
            let path = me.path_of(&name);
            match op(&me.source(), Op::Mkdir(path)).await {
                Ok(()) => {
                    me.after_change(Some(name));
                }
                Err(e) => me.report(&i18n_f("Could not create the folder: {reason}", &[("reason", &e.message)])),
            }
        });
    }

    pub fn new_file(self: &Rc<Self>) {
        if !self.is_connected() || self.cwd().is_empty() {
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            let Some(name) =
                dialogs::ask_name(&i18n("New File"), "", &i18n("Create"), &me.existing_names()).await
            else {
                return;
            };
            let path = me.path_of(&name);
            match op(&me.source(), Op::Touch(path)).await {
                Ok(()) => me.after_change(Some(name)),
                Err(e) => me.report(&i18n_f("Could not create the file: {reason}", &[("reason", &e.message)])),
            }
        });
    }

    pub fn rename(self: &Rc<Self>) {
        let sel = self.selected();
        let [e] = sel.as_slice() else { return };
        let old = e.name.clone();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let others: Vec<String> = me.existing_names().into_iter().filter(|n| *n != old).collect();
            let Some(name) = dialogs::ask_name(&i18n("Rename"), &old, &i18n("Rename"), &others).await else {
                return;
            };
            if name == old {
                return;
            }
            let (from, to) = (me.path_of(&old), me.path_of(&name));
            match op(&me.source(), Op::Rename(from, to)).await {
                Ok(()) => me.after_change(Some(name)),
                Err(e) => me.report(&i18n_f("Could not rename “{name}”: {reason}", &[("name", &old), ("reason", &e.message)])),
            }
        });
    }

    pub fn delete(self: &Rc<Self>) {
        let sel = self.selected();
        if sel.is_empty() {
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            if me.is_local() {
                me.trash(sel).await;
                return;
            }
            let ask = crate::config::get().confirm_delete;
            if ask {
                let heading = match sel.as_slice() {
                    [one] => i18n_f("Delete “{name}”?", &[("name", &one.name)]),
                    many => ni18n_f(
                        "Delete {n} Item?",
                        "Delete {n} Items?",
                        many.len() as u32,
                        &[("n", &many.len().to_string())],
                    ),
                };
                let body = if sel.iter().any(|e| e.is_dir) {
                    i18n("Folders are deleted with everything in them. This cannot be undone.")
                } else {
                    i18n("Deleted files cannot be recovered.")
                };
                if !dialogs::confirm(&heading, &body, &i18n("Delete"), true).await {
                    return;
                }
            }
            let items: Vec<(String, bool)> = sel
                .iter()
                .map(|e| (me.path_of(&e.name), e.is_dir && !e.is_link))
                .collect();
            if let Some(win) = me.win.borrow().upgrade() {
                win.set_busy(&ni18n_f(
                    "Deleting {n} item",
                    "Deleting {n} items",
                    items.len() as u32,
                    &[("n", &items.len().to_string())],
                ));
            }
            let result = op(&me.source(), Op::Remove(items)).await;
            if let Some(win) = me.win.borrow().upgrade() {
                win.clear_busy();
            }
            match result {
                Ok(()) => me.after_change(None),
                Err(e) => {
                    me.report(&i18n_f("Could not delete: {reason}", &[("reason", &e.message)]));
                    me.reload();
                }
            }
        });
    }

    async fn trash(self: &Rc<Self>, sel: Vec<Entry>) {
        let mut failed = None;
        for e in &sel {
            let file = gio::File::for_path(self.path_of(&e.name));
            if let Err(err) = file.trash_future(glib::Priority::DEFAULT).await {
                failed = Some(err.to_string());
            }
        }
        if let Some(msg) = failed {
            self.report(&i18n_f("Could not move to the Trash: {reason}", &[("reason", &msg)]));
        }
        self.after_change(None);
    }

    pub fn info(self: &Rc<Self>) {
        let sel = self.selected();
        let [e] = sel.as_slice() else { return };
        let path = self.path_of(&e.name);
        let can_chmod = match &*self.source.borrow() {
            Source::Local => true,
            Source::Remote { session, .. } => session.caps.chmod,
            Source::None => false,
        };
        let me = self.clone();
        let e = e.clone();
        glib::spawn_future_local(async move {
            let Some(mode) = dialogs::info(&e, &path, !me.is_local(), can_chmod).await else {
                return;
            };
            match op(&me.source(), Op::Chmod(vec![path], mode)).await {
                Ok(()) => me.after_change(Some(e.name.clone())),
                Err(err) => me.report(&i18n_f(
                    "Could not change the permissions: {reason}",
                    &[("reason", &err.message)],
                )),
            }
        });
    }

    pub fn copy_path(&self) {
        let sel = self.selected();
        let text = if sel.is_empty() {
            self.cwd()
        } else {
            sel.iter().map(|e| self.path_of(&e.name)).collect::<Vec<_>>().join("\n")
        };
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&text);
        }
    }

    /// Open in GNOME Files: a selected folder opens itself, a selected file
    /// opens the folder holding it with the file picked out, and with
    /// nothing selected the folder the pane shows opens.
    pub fn show_in_files(&self) {
        let sel = self.selected();
        let (file, reveal) = match sel.first() {
            Some(e) if e.is_dir => (gio::File::for_path(self.path_of(&e.name)), false),
            Some(e) => (gio::File::for_path(self.path_of(&e.name)), true),
            None => (gio::File::for_path(self.shown_dir()), false),
        };
        let launcher = gtk::FileLauncher::new(Some(&file));
        let win = crate::ui::active_window();
        let report = |r: std::result::Result<(), glib::Error>| {
            if let Err(e) = r {
                tracing::warn!("open in Files: {e}");
            }
        };
        if reveal {
            launcher.open_containing_folder(win.as_ref(), gio::Cancellable::NONE, report);
        } else {
            launcher.launch(win.as_ref(), gio::Cancellable::NONE, report);
        }
    }

    fn existing_names(&self) -> Vec<String> {
        (0..self.store.n_items())
            .filter_map(|i| self.store.item(i).and_downcast::<glib::BoxedAnyObject>())
            .map(|b| b.borrow::<super::Row>().entry.name.clone())
            .collect()
    }

    fn after_change(self: &Rc<Self>, reveal: Option<String>) {
        let me = self.clone();
        let cwd = self.cwd();
        self.load(cwd);
        if let Some(name) = reveal {
            // After the listing lands.
            glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || me.reveal(&name));
        }
        if let Some(win) = self.win.borrow().upgrade() {
            win.folder_changed(self.side);
        }
    }

    fn report(&self, msg: &str) {
        if let Some(win) = self.win.borrow().upgrade() {
            win.report_error(msg);
        }
    }
}

enum Op {
    Mkdir(String),
    Touch(String),
    Rename(String, String),
    Remove(Vec<(String, bool)>),
    Chmod(Vec<String>, u32),
}

/// Change something in whatever the pane shows, off the main thread.
async fn op(source: &Source, op: Op) -> Result<()> {
    match source {
        Source::None => Ok(()),
        Source::Local => {
            runtime::run(async move {
                let mut b = LocalBackend;
                match op {
                    Op::Mkdir(p) => b.mkdir(&p).await,
                    Op::Touch(p) => tokio::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&p)
                        .await
                        .map(|_| ())
                        .map_err(crate::remote::Error::local),
                    Op::Rename(f, t) => b.rename(&f, &t).await,
                    Op::Remove(items) => {
                        for (p, dir) in items {
                            crate::remote::remove_recursive(&mut b, &p, dir).await?;
                        }
                        Ok(())
                    }
                    Op::Chmod(paths, mode) => {
                        for p in paths {
                            b.chmod(&p, mode).await?;
                        }
                        Ok(())
                    }
                }
            })
            .await
        }
        Source::Remote { session, .. } => {
            let s = session.clone();
            runtime::run(async move {
                match op {
                    Op::Mkdir(p) => s.mkdir(&p).await,
                    Op::Touch(p) => s.touch(&p).await,
                    Op::Rename(f, t) => s.rename(&f, &t).await,
                    Op::Remove(items) => s.remove(items).await,
                    Op::Chmod(paths, mode) => s.chmod(paths, mode).await,
                }
            })
            .await
        }
    }
}

/// What a server pane's drag carries.
const PANE_DRAG: &str = "cargo:pane-selection";

/// Drag the selection to the other pane; drop files from Files onto a
/// server pane to upload them.
fn install_dnd(pane: &Rc<Pane>) {
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    let me = Rc::downgrade(pane);
    drag.connect_prepare(move |_, _, _| {
        let me = me.upgrade()?;
        let sel = me.selected();
        if sel.is_empty() || !me.is_connected() {
            return None;
        }
        let win = me.win.borrow().upgrade()?;
        win.set_drag(me.side, sel.clone());
        if me.is_local() {
            let files: Vec<gio::File> = sel.iter().map(|e| gio::File::for_path(me.path_of(&e.name))).collect();
            let list = gdk::FileList::from_array(&files);
            Some(gdk::ContentProvider::for_value(&list.to_value()))
        } else {
            // A token: what was dragged is kept in the window (set_drag).
            Some(gdk::ContentProvider::for_value(&PANE_DRAG.to_value()))
        }
    });
    let me = Rc::downgrade(pane);
    drag.connect_drag_end(move |_, _, _| {
        if let Some(win) = me.upgrade().and_then(|p| p.win.borrow().upgrade()) {
            // After the drop has been handled: a drag that ended anywhere
            // else leaves nothing behind for the next one.
            glib::idle_add_local_once(move || win.clear_drag());
        }
    });
    pane.view.add_controller(drag);

    let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    drop.set_types(&[gdk::FileList::static_type(), glib::Type::STRING]);
    let me = Rc::downgrade(pane);
    drop.connect_drop(move |_, value, _, _| {
        let Some(me) = me.upgrade() else { return false };
        let Some(win) = me.win.borrow().upgrade() else { return false };
        if !me.is_connected() {
            return false;
        }
        if let Ok(list) = value.get::<gdk::FileList>() {
            if me.is_local() {
                return false;
            }
            let paths: Vec<std::path::PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            win.upload_paths(me.side, paths);
            return true;
        }
        if let Ok(s) = value.get::<String>() {
            if s == PANE_DRAG {
                return win.transfer_drag(me.side);
            }
        }
        false
    });
    pane.root.add_controller(drop);
}
