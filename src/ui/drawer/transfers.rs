//! The transfer queue's list: a row per job with its progress, speed and
//! time left, and a button to stop it, try it again, or put it away.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::{i18n, i18n_f, ni18n_f};
use crate::transfer::{self, Direction, Outcome, TransferEvent};
use crate::ui::format_size;

struct RowParts {
    row: gtk::ListBoxRow,
    subtitle: gtk::Label,
    bar: gtk::ProgressBar,
    button: gtk::Button,
    icon: gtk::Image,
    state: Cell<State>,
    rate: Cell<f64>,
    total: Cell<u64>,
    title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Queued,
    Running,
    Done,
    Failed,
}

pub struct Transfers {
    pub root: gtk::Stack,
    pub tools: gtk::Box,
    list: gtk::ListBox,
    rows: RefCell<HashMap<u64, RowParts>>,
    /// Told when the counts change (the rail's badge, the status bar).
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
    /// Told when a job ends: its outcome, and whether the queue is now empty.
    on_finished: RefCell<Option<Rc<dyn Fn(&str, &Outcome, bool)>>>,
}

impl Transfers {
    pub fn new() -> Rc<Transfers> {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("transfers-list");
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_child(Some(&list));
        scroller.set_vexpand(true);
        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("network-transmit-receive-symbolic"));
        empty.set_title(&i18n("No Transfers"));
        empty.set_description(Some(&i18n("Drag files between the panes, or use Upload and Download.")));
        empty.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&empty, Some("empty"));
        root.add_named(&scroller, Some("list"));
        root.set_visible_child_name("empty");

        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let clear = gtk::Button::with_label(&i18n("Clear Finished"));
        clear.add_css_class("flat");
        let stop = gtk::Button::with_label(&i18n("Stop All"));
        stop.add_css_class("flat");
        tools.append(&clear);
        tools.append(&stop);
        stop.connect_clicked(|_| transfer::cancel_all());

        let t = Rc::new(Transfers {
            root,
            tools,
            list,
            rows: RefCell::new(HashMap::new()),
            on_change: RefCell::new(None),
            on_finished: RefCell::new(None),
        });
        let me = Rc::downgrade(&t);
        clear.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.clear_finished();
            }
        });
        t
    }

    pub fn connect_change(&self, f: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(f));
    }

    pub fn connect_finished(&self, f: impl Fn(&str, &Outcome, bool) + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(f));
    }

    fn changed(&self) {
        let empty = self.rows.borrow().is_empty();
        self.root.set_visible_child_name(if empty { "empty" } else { "list" });
        let cb = self.on_change.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Jobs queued or running.
    pub fn active(&self) -> u32 {
        self.rows
            .borrow()
            .values()
            .filter(|r| matches!(r.state.get(), State::Queued | State::Running))
            .count() as u32
    }

    /// The summed speed of the running jobs.
    pub fn rate(&self) -> f64 {
        self.rows
            .borrow()
            .values()
            .filter(|r| r.state.get() == State::Running)
            .map(|r| r.rate.get())
            .sum()
    }

    pub fn clear_finished(&self) {
        let done: Vec<u64> = self
            .rows
            .borrow()
            .iter()
            .filter(|(_, r)| matches!(r.state.get(), State::Done | State::Failed))
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            self.remove(id);
        }
    }

    fn remove(&self, id: u64) {
        if let Some(parts) = self.rows.borrow_mut().remove(&id) {
            self.list.remove(&parts.row);
        }
        self.changed();
    }

    pub fn handle(self: &Rc<Self>, ev: TransferEvent) {
        match ev {
            TransferEvent::Added { id, title, site_name, from_name, direction, .. } => {
                let place = match (direction, from_name) {
                    (Direction::Relay, Some(from)) => i18n_f("from {from} to {site}", &[("from", &from), ("site", &site_name)]),
                    (Direction::Upload | Direction::Relay, _) => i18n_f("to {site}", &[("site", &site_name)]),
                    (Direction::Download, _) => i18n_f("from {site}", &[("site", &site_name)]),
                    (Direction::Sync, _) => site_name,
                };
                self.add(id, title, place, direction)
            }
            TransferEvent::Started { id } => {
                if let Some(r) = self.rows.borrow().get(&id) {
                    r.state.set(State::Running);
                    r.subtitle.set_text(&i18n("Starting"));
                    r.subtitle.remove_css_class("error");
                    r.bar.set_fraction(0.0);
                    r.button.set_icon_name("process-stop-symbolic");
                    r.button.set_tooltip_text(Some(&i18n("Stop")));
                }
                self.changed();
            }
            TransferEvent::Progress { id, done, total, rate, files_done, files_total, current } => {
                if let Some(r) = self.rows.borrow().get(&id) {
                    if r.state.get() != State::Running {
                        return;
                    }
                    r.rate.set(rate);
                    r.total.set(total);
                    let fraction = if total > 0 { done as f64 / total as f64 } else { 0.0 };
                    r.bar.set_fraction(fraction.clamp(0.0, 1.0));
                    let mut parts = vec![i18n_f(
                        "{done} of {total}",
                        &[("done", &format_size(done)), ("total", &format_size(total))],
                    )];
                    if rate > 1.0 {
                        parts.push(format!("{}/s", format_size(rate as u64)));
                        if total > done {
                            parts.push(time_left((total - done) as f64 / rate));
                        }
                    }
                    if files_total > 1 {
                        parts.push(i18n_f(
                            "file {n} of {total}",
                            &[("n", &(files_done + 1).min(files_total).to_string()), ("total", &files_total.to_string())],
                        ));
                        if !current.is_empty() && current != r.title {
                            parts.push(current);
                        }
                    }
                    r.subtitle.set_text(&parts.join(" · "));
                }
                let cb = self.on_change.borrow().clone();
                if let Some(cb) = cb {
                    cb();
                }
            }
            TransferEvent::Finished { id, outcome } => self.finish(id, outcome),
        }
    }

    /// `place` says where the files go, or come from.
    fn add(self: &Rc<Self>, id: u64, title: String, place: String, direction: Direction) {
        if let Some(r) = self.rows.borrow().get(&id) {
            // A retry: the same row, queued again.
            r.state.set(State::Queued);
            r.subtitle.set_text(&i18n("Waiting"));
            r.subtitle.remove_css_class("error");
            r.subtitle.set_tooltip_text(None);
            r.bar.set_fraction(0.0);
            r.button.set_icon_name("process-stop-symbolic");
            r.button.set_tooltip_text(Some(&i18n("Stop")));
            self.changed();
            return;
        }
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("transfer-row");
        let icon = gtk::Image::from_icon_name(match direction {
            Direction::Upload | Direction::Relay => "cargo-upload-symbolic",
            Direction::Download => "cargo-download-symbolic",
            Direction::Sync => "cargo-sync-symbolic",
        });
        icon.add_css_class("transfer-icon");
        line.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 3);
        text.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Label::new(Some(&title));
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.add_css_class("heading");
        let place = gtk::Label::new(Some(&place));
        place.add_css_class("dim-label");
        place.set_ellipsize(gtk::pango::EllipsizeMode::End);
        head.append(&name);
        head.append(&place);
        text.append(&head);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("transfer-bar");
        text.append(&bar);
        let subtitle = gtk::Label::new(Some(&i18n("Waiting")));
        subtitle.set_xalign(0.0);
        subtitle.add_css_class("caption");
        subtitle.add_css_class("dim-label");
        subtitle.add_css_class("numeric");
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&subtitle);
        line.append(&text);
        let button = gtk::Button::from_icon_name("process-stop-symbolic");
        button.add_css_class("flat");
        button.add_css_class("circular");
        button.set_valign(gtk::Align::Center);
        button.set_tooltip_text(Some(&i18n("Stop")));
        let me = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            let state = me.rows.borrow().get(&id).map(|r| r.state.get());
            match state {
                Some(State::Queued | State::Running) => transfer::cancel(id),
                Some(State::Failed) => transfer::retry(id),
                Some(State::Done) => me.remove(id),
                None => {}
            }
        });
        line.append(&button);
        row.set_child(Some(&line));
        self.list.append(&row);
        self.rows.borrow_mut().insert(
            id,
            RowParts {
                row,
                subtitle,
                bar,
                button,
                icon,
                state: Cell::new(State::Queued),
                rate: Cell::new(0.0),
                total: Cell::new(0),
                title,
            },
        );
        self.changed();
    }

    fn finish(self: &Rc<Self>, id: u64, outcome: Outcome) {
        let title = {
            let rows = self.rows.borrow();
            let Some(r) = rows.get(&id) else { return };
            r.rate.set(0.0);
            match &outcome {
                Outcome::Done => {
                    r.state.set(State::Done);
                    r.bar.set_fraction(1.0);
                    let total = r.total.get();
                    r.subtitle.set_text(&if total > 0 {
                        i18n_f("Done · {size}", &[("size", &format_size(total))])
                    } else {
                        i18n("Done")
                    });
                    r.subtitle.remove_css_class("error");
                    r.icon.set_icon_name(Some("object-select-symbolic"));
                    r.button.set_icon_name("window-close-symbolic");
                    r.button.set_tooltip_text(Some(&i18n("Remove From List")));
                }
                Outcome::Cancelled => {
                    r.state.set(State::Failed);
                    r.subtitle.set_text(&i18n("Stopped"));
                    r.button.set_icon_name("view-refresh-symbolic");
                    r.button.set_tooltip_text(Some(&i18n("Try Again")));
                }
                Outcome::Failed(msg) | Outcome::Partial(msg) => {
                    r.state.set(State::Failed);
                    r.subtitle.set_text(msg);
                    r.subtitle.set_tooltip_text(Some(msg));
                    r.subtitle.add_css_class("error");
                    r.icon.set_icon_name(Some("dialog-warning-symbolic"));
                    r.button.set_icon_name("view-refresh-symbolic");
                    r.button.set_tooltip_text(Some(&i18n("Try Again")));
                }
            }
            r.title.clone()
        };
        let idle = self.active() == 0;
        if outcome == Outcome::Done && crate::config::get().clear_finished {
            let me = Rc::downgrade(self);
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
                if let Some(me) = me.upgrade() {
                    let done = me.rows.borrow().get(&id).is_some_and(|r| r.state.get() == State::Done);
                    if done {
                        me.remove(id);
                    }
                }
            });
        }
        self.changed();
        let cb = self.on_finished.borrow().clone();
        if let Some(cb) = cb {
            cb(&title, &outcome, idle);
        }
    }

    /// "3 transfers, 2.4 MB/s" for the status bar, while any run.
    pub fn summary(&self) -> Option<String> {
        let n = self.active();
        if n == 0 {
            return None;
        }
        let mut s = ni18n_f("{n} transfer", "{n} transfers", n, &[("n", &n.to_string())]);
        let rate = self.rate();
        if rate > 1.0 {
            s.push_str(&format!(" · {}/s", format_size(rate as u64)));
        }
        Some(s)
    }
}

fn time_left(secs: f64) -> String {
    let s = secs.round() as u64;
    if s < 60 {
        i18n_f("{n} s left", &[("n", &s.to_string())])
    } else if s < 3600 {
        i18n_f("{n} min left", &[("n", &s.div_ceil(60).to_string())])
    } else {
        i18n_f(
            "{h} h {m} min left",
            &[("h", &(s / 3600).to_string()), ("m", &((s % 3600) / 60).to_string())],
        )
    }
}
