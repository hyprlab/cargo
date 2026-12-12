//! Synchronize: compare this computer's folder with the server's, show
//! what would change, then do it as one transfer.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::transfer::plan::{sync_plan, Action, SyncCompare, SyncDirection, SyncOptions};
use crate::transfer::{self, Request, Work};
use crate::ui::pane::Side;
use crate::ui::window::Win;
use crate::ui::{combo_row, format_size, switch_row};

pub fn open(win: &Rc<Win>) {
    let Some((local, server)) = win.sync_sides() else {
        if [Side::Local, Side::Remote].into_iter().any(|s| win.pane(s).site_id().is_some()) {
            win.set_status_note(&i18n("Synchronize compares this computer with a server. Show This Computer beside it first."));
        }
        return;
    };
    let Some(site) = win.site_on(server).and_then(|id| win.site(&id)) else { return };
    let local_dir = win.pane(local).cwd();
    let remote_dir = win.pane(server).cwd();

    let dialog = adw::Dialog::new();
    dialog.set_title(&i18n("Synchronize"));
    dialog.set_content_width(620);
    dialog.set_content_height(680);
    let header = adw::HeaderBar::new();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let page = adw::PreferencesPage::new();

    let places = adw::PreferencesGroup::new();
    let lrow = adw::ActionRow::new();
    lrow.set_title(&i18n("This Computer"));
    lrow.set_subtitle(&local_dir);
    lrow.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
    let rrow = adw::ActionRow::new();
    rrow.set_title(&site.display_name());
    rrow.set_subtitle(&remote_dir);
    rrow.add_prefix(&gtk::Image::from_icon_name("cargo-server-symbolic"));
    places.add(&lrow);
    places.add(&rrow);
    page.add(&places);

    let options = adw::PreferencesGroup::new();
    let direction = combo_row(
        &i18n("Direction"),
        &i18n("The other side is made to match."),
        &[i18n("Upload to the Server"), i18n("Download to This Computer")],
        0,
    );
    let compare = combo_row(
        &i18n("Copy a File When"),
        "",
        &[i18n("Newer or Resized"), i18n("Resized"), i18n("Always")],
        0,
    );
    let delete = switch_row(
        &i18n("Delete Extra Items"),
        &i18n("Items only on the other side are deleted there."),
        false,
    );
    delete.add_css_class("error");
    options.add(&direction);
    options.add(&compare);
    options.add(&delete);
    page.add(&options);

    let preview = adw::PreferencesGroup::new();
    preview.set_title(&i18n("Changes"));
    let summary = gtk::Label::new(Some(&i18n("Compare the folders to see what would change.")));
    summary.set_wrap(true);
    summary.set_xalign(0.0);
    summary.add_css_class("dim-label");
    preview.add(&summary);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_visible(false);
    list.set_margin_top(12);
    preview.add(&list);
    page.add(&preview);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.set_halign(gtk::Align::Center);
    let compare_btn = gtk::Button::with_label(&i18n("Compare"));
    compare_btn.add_css_class("pill");
    let run_btn = gtk::Button::with_label(&i18n("Synchronize"));
    run_btn.add_css_class("pill");
    run_btn.add_css_class("suggested-action");
    run_btn.set_sensitive(false);
    buttons.append(&compare_btn);
    buttons.append(&run_btn);
    let bg = adw::PreferencesGroup::new();
    bg.add(&buttons);
    page.add(&bg);
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));

    let plan: Rc<std::cell::RefCell<Option<Vec<Action>>>> = Rc::new(std::cell::RefCell::new(None));
    let options_of = {
        let (direction, compare, delete) = (direction.clone(), compare.clone(), delete.clone());
        let ftp = site.protocol.is_ftp();
        move || SyncOptions {
            direction: if direction.selected() == 0 { SyncDirection::Upload } else { SyncDirection::Download },
            compare: match compare.selected() {
                0 => SyncCompare::NewerOrDifferentSize,
                1 => SyncCompare::SizeOnly,
                _ => SyncCompare::Always,
            },
            delete_orphans: delete.is_active(),
            skip: crate::config::get().skip_globs(),
            tolerance: if ftp { 60 } else { 2 },
        }
    };
    // Counts option changes: a comparison started before one is dropped
    // when it lands, or a plan made for other options (another direction,
    // deletions on) could be run.
    let generation = Rc::new(std::cell::Cell::new(0u64));
    // Any option changed: the plan shown no longer holds.
    let stale = {
        let (plan, run_btn, summary, list, generation) =
            (plan.clone(), run_btn.clone(), summary.clone(), list.clone(), generation.clone());
        move || {
            generation.set(generation.get() + 1);
            *plan.borrow_mut() = None;
            run_btn.set_sensitive(false);
            list.set_visible(false);
            summary.set_text(&i18n("Compare the folders to see what would change."));
        }
    };
    let s = stale.clone();
    direction.connect_selected_notify(move |_| s());
    let s = stale.clone();
    compare.connect_selected_notify(move |_| s());
    delete.connect_active_notify(move |_| stale());

    let (plan_c, summary_c, list_c, run_c, site_c, ld, rd) =
        (plan.clone(), summary.clone(), list.clone(), run_btn.clone(), site.clone(), local_dir.clone(), remote_dir.clone());
    let gen_c = generation.clone();
    compare_btn.connect_clicked(move |b| {
        let opts = options_of();
        let started = gen_c.get();
        let generation = gen_c.clone();
        b.set_sensitive(false);
        summary_c.set_text(&i18n("Comparing…"));
        let (plan, summary, list, run_btn, b) = (plan_c.clone(), summary_c.clone(), list_c.clone(), run_c.clone(), b.clone());
        let (site, ld, rd) = (site_c.clone(), ld.clone(), rd.clone());
        glib::spawn_future_local(async move {
            let result = crate::runtime::run(async move {
                let mut conn = transfer::pool::take(&site).await?;
                let r = sync_plan(conn.as_mut(), std::path::Path::new(&ld), &rd, &opts).await;
                if r.is_ok() {
                    transfer::pool::give_back(&site, conn);
                } else {
                    conn.disconnect().await;
                }
                r
            })
            .await;
            b.set_sensitive(true);
            if generation.get() != started {
                return;
            }
            match result {
                Ok(actions) => {
                    show_plan(&actions, &summary, &list);
                    run_btn.set_sensitive(!actions.is_empty());
                    *plan.borrow_mut() = Some(actions);
                }
                Err(e) => {
                    summary.set_text(&i18n_f("Could not compare: {reason}", &[("reason", &e.message)]));
                    list.set_visible(false);
                }
            }
        });
    });

    let (d, site_r) = (dialog.clone(), site.clone());
    run_btn.connect_clicked(move |_| {
        let Some(actions) = plan.borrow_mut().take() else { return };
        let name = crate::remote::path::name(&remote_dir).to_string();
        transfer::enqueue(Request {
            site: site_r.clone(),
            title: i18n_f("Synchronize {folder}", &[("folder", if name.is_empty() { "/" } else { &name })]),
            work: Work::Plan(actions),
            policy: Some(crate::config::ConflictPolicy::Overwrite),
            done: None,
        });
        d.close();
    });
    dialog.present(Some(&win.window));
}

fn show_plan(actions: &[Action], summary: &gtk::Label, list: &gtk::ListBox) {
    while let Some(c) = list.first_child() {
        list.remove(&c);
    }
    if actions.is_empty() {
        summary.set_text(&i18n("The folders already match."));
        list.set_visible(false);
        return;
    }
    let copies = actions.iter().filter(|a| a.is_file_copy()).count();
    let bytes: u64 = actions.iter().map(Action::bytes).sum();
    let deletes = actions
        .iter()
        .filter(|a| matches!(a, Action::DeleteLocal { .. } | Action::DeleteRemote { .. }))
        .count();
    let mut text = ni18n_f(
        "{n} file to copy ({size})",
        "{n} files to copy ({size})",
        copies as u32,
        &[("n", &copies.to_string()), ("size", &format_size(bytes))],
    );
    if deletes > 0 {
        text.push_str(", ");
        text.push_str(&ni18n_f("{n} to delete", "{n} to delete", deletes as u32, &[("n", &deletes.to_string())]));
    }
    summary.set_text(&text);
    for a in actions.iter().take(300) {
        let row = adw::ActionRow::new();
        let (icon, title, sub) = match a {
            Action::Upload { remote, size, .. } => ("cargo-upload-symbolic", remote.clone(), format_size(*size)),
            Action::Download { local, size, .. } => ("cargo-download-symbolic", local.to_string_lossy().into_owned(), format_size(*size)),
            Action::MkdirRemote(p) => ("folder-new-symbolic", p.clone(), i18n("New folder")),
            Action::MkdirLocal(p) => ("folder-new-symbolic", p.to_string_lossy().into_owned(), i18n("New folder")),
            Action::DeleteRemote { path, .. } => ("user-trash-symbolic", path.clone(), i18n("Delete")),
            Action::DeleteLocal { path, .. } => ("user-trash-symbolic", path.to_string_lossy().into_owned(), i18n("Delete")),
        };
        row.set_title(&glib::markup_escape_text(&title));
        row.set_subtitle(&sub);
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        if icon == "user-trash-symbolic" {
            row.add_css_class("error");
        }
        list.append(&row);
    }
    if actions.len() > 300 {
        let more = adw::ActionRow::new();
        more.set_title(&ni18n_f(
            "And {n} more",
            "And {n} more",
            (actions.len() - 300) as u32,
            &[("n", &(actions.len() - 300).to_string())],
        ));
        list.append(&more);
    }
    list.set_visible(true);
}
