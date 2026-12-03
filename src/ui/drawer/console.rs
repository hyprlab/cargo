//! The console: every command each connection sends and every reply it
//! gets, as they happen, colored by kind, filterable by connection.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::console::{ConsoleLine, LineKind};
use crate::i18n::i18n;

pub struct ConsoleView {
    pub root: gtk::ScrolledWindow,
    pub tools: gtk::Box,
    view: gtk::TextView,
    buffer: gtk::TextBuffer,
    lines: RefCell<VecDeque<ConsoleLine>>,
    /// The connections seen, for the filter: (conn id, label).
    conns: RefCell<Vec<(u64, String)>>,
    filter_model: gtk::StringList,
    filter: gtk::DropDown,
    /// Shown connection, or None for all.
    shown: Cell<Option<u64>>,
    /// Follow new lines while scrolled to the end.
    follow: Rc<Cell<bool>>,
    /// Lines in the buffer, to trim the oldest.
    in_buffer: Cell<usize>,
}

impl ConsoleView {
    pub fn new() -> Rc<ConsoleView> {
        let buffer = gtk::TextBuffer::new(None);
        let view = gtk::TextView::with_buffer(&buffer);
        view.set_editable(false);
        view.set_cursor_visible(false);
        view.set_monospace(true);
        view.add_css_class("console-view");
        view.set_left_margin(12);
        view.set_right_margin(12);
        view.set_top_margin(8);
        view.set_bottom_margin(8);
        view.set_wrap_mode(if crate::config::get().console_wrap {
            gtk::WrapMode::WordChar
        } else {
            gtk::WrapMode::None
        });
        let root = gtk::ScrolledWindow::new();
        root.set_child(Some(&view));
        root.set_vexpand(true);

        let filter_model = gtk::StringList::new(&[&i18n("All Connections")]);
        let filter = gtk::DropDown::new(Some(filter_model.clone()), None::<gtk::Expression>);
        filter.set_tooltip_text(Some(&i18n("Connection")));
        filter.add_css_class("flat");
        let wrap = gtk::ToggleButton::new();
        wrap.set_icon_name("format-justify-left-symbolic");
        wrap.set_tooltip_text(Some(&i18n("Wrap Lines")));
        wrap.add_css_class("flat");
        wrap.set_active(crate::config::get().console_wrap);
        let copy = crate::ui::icon_button("edit-copy-symbolic", &i18n("Copy All"));
        let save = crate::ui::icon_button("document-save-symbolic", &i18n("Save As…"));
        let clear = crate::ui::icon_button("edit-clear-all-symbolic", &i18n("Clear"));
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tools.append(&filter);
        tools.append(&wrap);
        tools.append(&copy);
        tools.append(&save);
        tools.append(&clear);

        let follow = Rc::new(Cell::new(true));
        let adj = root.vadjustment();
        let f = follow.clone();
        adj.connect_value_changed(move |a| {
            f.set(a.value() + a.page_size() >= a.upper() - 24.0);
        });

        let c = Rc::new(ConsoleView {
            root,
            tools,
            view,
            buffer,
            lines: RefCell::new(VecDeque::new()),
            conns: RefCell::new(Vec::new()),
            filter_model,
            filter,
            shown: Cell::new(None),
            follow,
            in_buffer: Cell::new(0),
        });
        c.make_tags();
        let me = Rc::downgrade(&c);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.color_tags();
            }
        });
        let me = Rc::downgrade(&c);
        c.filter.connect_selected_notify(move |d| {
            if let Some(me) = me.upgrade() {
                let pick = d.selected();
                let shown = if pick == 0 {
                    None
                } else {
                    me.conns.borrow().get(pick as usize - 1).map(|(id, _)| *id)
                };
                me.shown.set(shown);
                me.rerender();
            }
        });
        let v = c.view.clone();
        wrap.connect_toggled(move |b| {
            let on = b.is_active();
            v.set_wrap_mode(if on { gtk::WrapMode::WordChar } else { gtk::WrapMode::None });
            crate::config::update(|s| s.console_wrap = on);
        });
        let me = Rc::downgrade(&c);
        copy.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                let (s, e) = me.buffer.bounds();
                if let Some(d) = gtk::gdk::Display::default() {
                    d.clipboard().set_text(&me.buffer.text(&s, &e, false));
                }
            }
        });
        let me = Rc::downgrade(&c);
        save.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.save();
            }
        });
        let me = Rc::downgrade(&c);
        clear.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.lines.borrow_mut().clear();
                me.rerender();
            }
        });
        c
    }

    fn make_tags(&self) {
        let table = self.buffer.tag_table();
        for name in ["time", "label", "sent", "received", "info", "error"] {
            let tag = gtk::TextTag::new(Some(name));
            table.add(&tag);
        }
        if let Some(t) = table.lookup("label") {
            t.set_weight(700);
        }
        self.color_tags();
    }

    /// Colors that read on the current light or dark ground.
    fn color_tags(&self) {
        let sm = adw::StyleManager::default();
        let dark = sm.is_dark();
        let table = self.buffer.tag_table();
        let accent = sm.accent_color_rgba();
        let set = |name: &str, color: &str| {
            if let Some(t) = table.lookup(name) {
                t.set_foreground(Some(color));
            }
        };
        if let Some(t) = table.lookup("sent") {
            t.set_foreground_rgba(Some(&accent));
        }
        set("error", if dark { "#ff7b63" } else { "#c01c28" });
        let dim = if dark { "rgba(255,255,255,0.55)" } else { "rgba(0,0,0,0.5)" };
        set("time", dim);
        set("info", dim);
    }

    pub fn push(&self, line: ConsoleLine) {
        if !self.conns.borrow().iter().any(|(id, _)| *id == line.conn) {
            self.conns.borrow_mut().push((line.conn, line.label.to_string()));
            let n = self.conns.borrow().iter().filter(|(_, l)| l == &*line.label).count();
            let label = if n > 1 { format!("{} ({n})", line.label) } else { line.label.to_string() };
            self.filter_model.append(&label);
        }
        let max = crate::config::get().console_max_lines.max(200) as usize;
        {
            let mut lines = self.lines.borrow_mut();
            lines.push_back(line.clone());
            while lines.len() > max {
                lines.pop_front();
            }
        }
        if self.shown.get().is_none_or(|id| id == line.conn) {
            self.append(&line);
            let count = self.in_buffer.get() + 1;
            self.in_buffer.set(count);
            // Trim in steps, not a line at a time.
            if count > max + 500 {
                let drop = count - max;
                let mut start = self.buffer.start_iter();
                let mut end = self.buffer.start_iter();
                end.forward_lines(drop as i32);
                self.buffer.delete(&mut start, &mut end);
                self.in_buffer.set(count - drop);
            }
        }
    }

    fn append(&self, line: &ConsoleLine) {
        let mut end = self.buffer.end_iter();
        if crate::config::get().console_timestamps {
            self.buffer.insert_with_tags_by_name(&mut end, &format!("{} ", line.time.format("%H:%M:%S")), &["time"]);
        }
        self.buffer.insert_with_tags_by_name(&mut end, &line.label, &["label"]);
        let (mark, tag) = match line.kind {
            LineKind::Sent => (" > ", "sent"),
            LineKind::Received => (" < ", "received"),
            LineKind::Info => (" · ", "info"),
            LineKind::Error => (" ! ", "error"),
        };
        self.buffer.insert_with_tags_by_name(&mut end, mark, &[tag]);
        self.buffer.insert_with_tags_by_name(&mut end, &line.text, &[tag]);
        self.buffer.insert(&mut end, "\n");
        if self.follow.get() {
            let mark = self.buffer.create_mark(None, &self.buffer.end_iter(), false);
            self.view.scroll_mark_onscreen(&mark);
            self.buffer.delete_mark(&mark);
        }
    }

    fn rerender(&self) {
        self.buffer.set_text("");
        let shown = self.shown.get();
        let mut n = 0;
        for line in self.lines.borrow().iter() {
            if shown.is_none_or(|id| id == line.conn) {
                self.append(line);
                n += 1;
            }
        }
        self.in_buffer.set(n);
    }

    fn save(&self) {
        let (s, e) = self.buffer.bounds();
        let text = self.buffer.text(&s, &e, false).to_string();
        let dialog = gtk::FileDialog::new();
        dialog.set_title(&i18n("Save Console"));
        dialog.set_initial_name(Some("cargo-console.txt"));
        let win = crate::ui::active_window();
        dialog.save(win.as_ref(), gio::Cancellable::NONE, move |r| {
            if let Ok(file) = r {
                let _ = file.replace_contents(
                    text.as_bytes(),
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                    gio::Cancellable::NONE,
                );
            }
        });
    }

    /// Show one connection's lines, for "Show in Console" from a site.
    pub fn show_conn(&self, conn: u64) {
        let pos = self.conns.borrow().iter().position(|(id, _)| *id == conn);
        if let Some(p) = pos {
            self.filter.set_selected(p as u32 + 1);
        }
    }

    pub fn grab_focus(&self) {
        glib::idle_add_local_once({
            let v = self.view.clone();
            move || {
                v.grab_focus();
            }
        });
    }
}
