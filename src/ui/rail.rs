//! The site rail: Hylki's account rail, holding a circle per saved site.
//!
//! Quick Connect sits at its head; under a rule, one circle per site in the
//! site's color, a dot at its foot saying whether it is connected; then Add
//! Site. At the foot, Transfers (with the count running) and Console, and
//! under a rule of its own, Settings, with a pending update's indicator
//! above it (ui/updates.rs). One click on a circle connects to the
//! site, or shows it when it is connected already. The item on screen is
//! marked by a bar at the window's edge, the item under the pointer is named
//! beside it at once, and a right click or a hold opens a site's menu.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::i18n::i18n;
use crate::session::SessionState;

mod dnd;

/// The strip's width.
pub const RAIL_WIDTH: i32 = 64;
/// The circles' size.
const CIRCLE: i32 = 34;
/// The update indicator's icon, Hylki's: from the GNOME Icon Library, its
/// strokes drawn as fills so that every GTK recolors it.
const UPDATE_ICON: &str = "arrows-circle-rotated-symbolic";

/// What the rail asks the window to do.
#[derive(Clone, Debug)]
pub enum RailEvent {
    QuickConnect,
    Pick(String),
    AddSite,
    Transfers,
    Console,
    Settings,
    /// The update indicator: the update dialog.
    Update,
    Connect(String),
    Disconnect(String),
    Edit(String),
    Duplicate(String),
    MoveUp(String),
    MoveDown(String),
    /// A site dragged to the gap before the site at this index (the
    /// count of sites for the end).
    Reorder(String, usize),
    Remove(String),
    /// Keep a Quick Connect session as a site.
    Save(String),
    /// Show only this site's lines in the console.
    ShowConsole(String),
    /// An SSH session to the site in the desktop's terminal.
    Terminal(String),
    /// Show the site in the left pane, in place of this computer.
    OpenLeft(String),
    /// Show the site in the right pane.
    OpenRight(String),
}

/// One site, as the rail draws it.
#[derive(Clone, Debug)]
pub struct RailSite {
    pub id: String,
    pub name: String,
    pub address: String,
    /// Its initials, emoji or picture.
    pub face: crate::ui::disc::Face,
    pub color: String,
    pub state: Option<SessionState>,
    pub transient: bool,
    /// An SSH server, which a terminal can sign in to.
    pub ssh: bool,
}

/// Everything the rail shows.
#[derive(Clone, Debug, Default)]
pub struct RailModel {
    pub sites: Vec<RailSite>,
    /// The sites on screen, in either pane.
    pub picked: Vec<String>,
    pub transfers_running: u32,
    /// "transfers" or "console" while the drawer shows it.
    pub drawer: Option<String>,
    pub status_dots: bool,
    /// The update indicator's label while an update is pending.
    pub update: Option<String>,
}

pub struct Rail {
    pub root: gtk::Box,
    on_event: Rc<dyn Fn(RailEvent)>,
    transfers_badge: RefCell<Option<gtk::Label>>,
}

impl Rail {
    pub fn new(on_event: impl Fn(RailEvent) + 'static) -> Rc<Rail> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("account-rail");
        root.set_size_request(RAIL_WIDTH, -1);
        let rail = Rc::new(Rail {
            root,
            on_event: Rc::new(on_event),
            transfers_badge: RefCell::new(None),
        });
        rail.install_actions();
        rail
    }

    fn install_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        let names: [(&str, fn(String) -> RailEvent); 12] = [
            ("connect", RailEvent::Connect),
            ("disconnect", RailEvent::Disconnect),
            ("edit", RailEvent::Edit),
            ("duplicate", RailEvent::Duplicate),
            ("move-up", RailEvent::MoveUp),
            ("move-down", RailEvent::MoveDown),
            ("remove", RailEvent::Remove),
            ("save", RailEvent::Save),
            ("console", RailEvent::ShowConsole),
            ("terminal", RailEvent::Terminal),
            ("open-left", RailEvent::OpenLeft),
            ("open-right", RailEvent::OpenRight),
        ];
        for (name, make) in names {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let cb = self.on_event.clone();
            action.connect_activate(move |_, v| {
                if let Some(id) = v.and_then(|v| v.get::<String>()) {
                    cb(make(id));
                }
            });
            group.add_action(&action);
        }
        self.root.insert_action_group("rail", Some(&group));
    }

    /// Redraw the strip.
    pub fn rebuild(&self, model: &RailModel) {
        while let Some(child) = self.root.first_child() {
            self.root.remove(&child);
        }

        // Quick Connect, then the sites under a rule, then Add Site.
        let list = rail_list();
        let quick = rail_row(&icon_circle("cargo-quick-connect-symbolic", "rail-quick"), &i18n("Quick Connect"));
        list.append(&quick);
        let mut rows: Vec<(gtk::ListBoxRow, RailEvent)> = vec![(quick, RailEvent::QuickConnect)];
        let mut first_site: Option<gtk::ListBoxRow> = None;
        let mut site_rows = Vec::new();
        for s in &model.sites {
            let circle = site_circle(s, model.status_dots);
            let tip = if s.address.is_empty() || s.address == s.name {
                s.name.clone()
            } else {
                format!("{}\n{}", s.name, s.address)
            };
            let row = rail_row(&circle, &tip);
            if model.picked.contains(&s.id) {
                mark_picked(&row);
            }
            attach_menu(&row, s);
            dnd::drag_source(&row, &s.id);
            site_rows.push(row.clone());
            list.append(&row);
            first_site.get_or_insert_with(|| row.clone());
            rows.push((row, RailEvent::Pick(s.id.clone())));
        }
        let add = rail_row(&icon_circle("cargo-site-add-symbolic", "rail-add"), &i18n("Add Site"));
        list.append(&add);
        rows.push((add.clone(), RailEvent::AddSite));
        let rule_before = first_site.unwrap_or(add);
        list.set_header_func(move |row, _| {
            if *row == rule_before {
                let rule = gtk::Separator::new(gtk::Orientation::Horizontal);
                rule.add_css_class("rail-rule");
                rule.add_css_class("rail-divider");
                row.set_header(Some(&rule));
            } else {
                row.set_header(None::<&gtk::Widget>);
            }
        });
        let cb = self.on_event.clone();
        list.connect_row_activated(move |_, row| {
            if let Some((_, ev)) = rows.iter().find(|(r, _)| r == row) {
                cb(ev.clone());
            }
        });
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_vexpand(true);
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        let ids = model.sites.iter().map(|s| s.id.clone()).collect();
        dnd::drop_target(&list, &scroller, site_rows, ids, self.on_event.clone());
        scroller.set_child(Some(&list));
        self.root.append(&scroller);

        // The foot: Transfers and Console, then Settings under its own rule.
        let foot = rail_list();
        let img = gtk::Image::from_icon_name("network-transmit-receive-symbolic");
        let (overlay, badge) = with_badge(&img, model.transfers_running);
        *self.transfers_badge.borrow_mut() = Some(badge);
        let transfers = rail_row(&overlay, &i18n("Transfers"));
        let console = rail_row(&gtk::Image::from_icon_name("utilities-terminal-symbolic"), &i18n("Console"));
        match model.drawer.as_deref() {
            Some("transfers") => mark_picked(&transfers),
            Some("console") => mark_picked(&console),
            _ => {}
        }
        foot.append(&transfers);
        foot.append(&console);
        let cb = self.on_event.clone();
        let (t, c) = (transfers.clone(), console.clone());
        foot.connect_row_activated(move |_, row| {
            if *row == t {
                cb(RailEvent::Transfers);
            } else if *row == c {
                cb(RailEvent::Console);
            }
        });
        self.root.append(&foot);

        let rule = gtk::Separator::new(gtk::Orientation::Horizontal);
        rule.add_css_class("rail-rule");
        rule.add_css_class("rail-settings-rule");
        self.root.append(&rule);
        let settings_list = rail_list();
        let update = model.update.as_deref().map(|label| {
            let icon = gtk::Image::from_icon_name(UPDATE_ICON);
            icon.add_css_class("rail-update");
            let row = rail_row(&icon, label);
            settings_list.append(&row);
            row
        });
        let settings = rail_row(&gtk::Image::from_icon_name("emblem-system-symbolic"), &i18n("Settings"));
        settings_list.append(&settings);
        let cb = self.on_event.clone();
        // Weak: the handler lives on the list, which holds the row.
        let update = update.map(|row| row.downgrade());
        settings_list.connect_row_activated(move |_, row| {
            if update.as_ref().and_then(|r| r.upgrade()).as_ref() == Some(row) {
                cb(RailEvent::Update);
            } else {
                cb(RailEvent::Settings);
            }
        });
        self.root.append(&settings_list);
    }

    /// Keep the running count current between rebuilds.
    pub fn set_transfers_running(&self, n: u32) {
        if let Some(b) = self.transfers_badge.borrow().as_ref() {
            b.set_text(&n.to_string());
            b.set_visible(n > 0);
        }
    }
}

fn rail_list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    // Picks come by activation alone: GTK's own selection follows the
    // focus, and a menu closing hands the focus back to its row, which
    // would move the marker with no pick.
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("navigation-sidebar");
    list.add_css_class("account-rail-list");
    list
}

fn mark_picked(row: &gtk::ListBoxRow) {
    row.add_css_class("rail-picked");
    row.update_state(&[gtk::accessible::State::Selected(Some(true))]);
}

/// A site's circle: its color and initials (or emoji), and a dot for the
/// connection.
fn site_circle(s: &RailSite, dots: bool) -> gtk::Widget {
    // Drawn once into pixels, the letters centred on their ink.
    let circle = crate::ui::disc::picture(&s.face, &s.color, CIRCLE, s.transient);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&circle));
    if dots {
        if let Some(state) = s.state {
            let class = match state {
                SessionState::Connected => Some("connected"),
                SessionState::Connecting | SessionState::Reconnecting => Some("connecting"),
                SessionState::Failed => Some("failed"),
                SessionState::Closed => None,
            };
            if let Some(class) = class {
                let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                dot.add_css_class("rail-dot");
                dot.add_css_class(class);
                dot.set_halign(gtk::Align::End);
                dot.set_valign(gtk::Align::End);
                dot.set_can_target(false);
                overlay.add_overlay(&dot);
            }
        }
    }
    overlay.upcast()
}

/// An icon on a disc the circles' size.
fn icon_circle(icon: &str, class: &str) -> gtk::Widget {
    let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    circle.add_css_class("account-circle");
    circle.add_css_class(class);
    circle.set_size_request(CIRCLE, CIRCLE);
    circle.set_hexpand(false);
    let img = gtk::Image::from_icon_name(icon);
    img.set_hexpand(true);
    img.set_halign(gtk::Align::Center);
    img.set_valign(gtk::Align::Center);
    circle.append(&img);
    if class == "rail-add" {
        let ring = gtk::DrawingArea::new();
        ring.set_hexpand(true);
        ring.set_vexpand(true);
        ring.set_can_target(false);
        ring.set_draw_func(draw_ring);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&circle));
        overlay.add_overlay(&ring);
        return overlay.upcast();
    }
    circle.upcast()
}

/// The add site circle's ring, drawn as one cairo arc. CSS borders,
/// outlines and inset shadows on a rounded box are all drawn in slices by
/// GSK, and at some fractional scales (125%) the seams show as bright ticks
/// at the four compass points.
fn draw_ring(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32) {
    let c = area.color();
    let (w, h) = (f64::from(w), f64::from(h));
    let line = 2.0;
    let r = w.min(h) / 2.0 - line / 2.0;
    cr.set_source_rgba(f64::from(c.red()), f64::from(c.green()), f64::from(c.blue()), f64::from(c.alpha()) * 0.18);
    cr.set_line_width(line);
    cr.arc(w / 2.0, h / 2.0, r, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
}

/// A count in a pill over an icon's corner.
fn with_badge(child: &impl IsA<gtk::Widget>, n: u32) -> (gtk::Overlay, gtk::Label) {
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(child));
    let badge = gtk::Label::new(Some(&n.to_string()));
    badge.add_css_class("rail-badge");
    badge.set_halign(gtk::Align::End);
    badge.set_valign(gtk::Align::Start);
    badge.set_can_target(false);
    badge.set_visible(n > 0);
    overlay.add_overlay(&badge);
    (overlay, badge)
}

/// The right-click (or hold) menu of a site, beside its circle.
fn attach_menu(row: &gtk::ListBoxRow, s: &RailSite) {
    use crate::ui::menu::targeted;
    let connected = matches!(
        s.state,
        Some(SessionState::Connected | SessionState::Connecting | SessionState::Reconnecting)
    );
    let (id, ssh, transient) = (s.id.clone(), s.ssh, s.transient);
    // Built when it opens, and gone when it closes: no menu waits on every
    // circle of the rail.
    let sections = move || {
        let mut first = Vec::new();
        if connected {
            first.push(targeted(i18n("Disconnect"), "rail.disconnect", &id));
            first.push(targeted(i18n("Show in Console"), "rail.console", &id));
        } else {
            first.push(targeted(i18n("Connect"), "rail.connect", &id));
        }
        if ssh {
            first.push(targeted(i18n("Open in Terminal"), "rail.terminal", &id));
        }
        // Two servers side by side, to copy from one to the other.
        let sides = vec![
            targeted(i18n("Open on Left"), "rail.open-left", &id),
            targeted(i18n("Open on Right"), "rail.open-right", &id),
        ];
        let mut second = Vec::new();
        let mut third = Vec::new();
        if transient {
            second.push(targeted(i18n("Save as Site…"), "rail.save", &id));
        } else {
            second.push(targeted(i18n("Edit…"), "rail.edit", &id));
            second.push(targeted(i18n("Duplicate"), "rail.duplicate", &id));
            second.push(targeted(i18n("Move Up"), "rail.move-up", &id));
            second.push(targeted(i18n("Move Down"), "rail.move-down", &id));
            third.push(targeted(i18n("Remove…"), "rail.remove", &id));
        }
        vec![first, sides, second, third]
    };
    // Weak: the gesture holding this lives on the row, and a strong
    // reference back would keep every rebuilt row alive.
    let open = {
        let row = row.downgrade();
        move || {
            let Some(row) = row.upgrade() else { return };
            let pop = crate::ui::menu::build(&row, sections());
            pop.set_has_arrow(true);
            pop.set_position(gtk::PositionType::Right);
            pop.set_pointing_to(item_rect(&row).as_ref());
            pop.popup();
        }
    };
    let open = std::rc::Rc::new(open);
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_SECONDARY);
    let o = open.clone();
    click.connect_pressed(move |g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        o();
    });
    row.add_controller(click);
    let hold = gtk::GestureLongPress::new();
    hold.set_touch_only(true);
    hold.connect_pressed(move |g, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        open();
    });
    row.add_controller(hold);
}

/// One item of the strip: its icon or circle centred, with the edge marker
/// and the hover label.
fn rail_row(child: &impl IsA<gtk::Widget>, tip: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.add_css_class("account-rail-row");
    child.set_halign(gtk::Align::Center);
    child.set_valign(gtk::Align::Center);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(child));
    let marker = gtk::Box::new(gtk::Orientation::Vertical, 0);
    marker.add_css_class("rail-edge-marker");
    marker.set_halign(gtk::Align::Start);
    marker.set_valign(gtk::Align::Center);
    marker.set_can_target(false);
    overlay.add_overlay(&marker);
    row.set_child(Some(&overlay));
    hover_label(&row, tip);
    row
}

/// How far the hover label's arrow reaches out of it, and how tall it is
/// where it meets it.
const LABEL_ARROW_DEPTH: f64 = 7.0;
const LABEL_ARROW_HEIGHT: f64 = 14.0;
/// How far the arrow tip stands from the circle.
const LABEL_TIP_GAP: f32 = 5.0;
/// Room left round the label for its shadow.
const LABEL_SHADOW: f64 = 4.0;

/// Name a strip item beside it the moment the pointer is on it, in place
/// of a tooltip's wait: the strip is icons alone, read by pointing along
/// it. The first line is the name, any after it (the address) dimmer.
fn hover_label(row: &gtk::ListBoxRow, tip: &str) {
    row.update_property(&[gtk::accessible::Property::Label(tip)]);
    let mut lines = tip.lines();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_valign(gtk::Align::Center);
    let pad = LABEL_SHADOW as i32;
    body.set_margin_start(pad + LABEL_ARROW_DEPTH as i32 + 10);
    body.set_margin_end(pad + 10);
    body.set_margin_top(pad + 6);
    body.set_margin_bottom(pad + 6);
    if let Some(name) = lines.next() {
        let label = gtk::Label::new(Some(name));
        label.add_css_class("caption-heading");
        label.set_halign(gtk::Align::Start);
        body.append(&label);
    }
    for line in lines {
        let label = gtk::Label::new(Some(line));
        label.add_css_class("dim-label");
        label.add_css_class("caption");
        label.set_halign(gtk::Align::Start);
        body.append(&label);
    }
    // GTK's own arrow has a fixed size, larger than this wants: the bubble
    // and a smaller arrow are drawn as one shape behind the text.
    let shape = gtk::DrawingArea::new();
    shape.add_css_class("rail-hover-shape");
    shape.set_draw_func(draw_hover_shape);
    let content = gtk::Overlay::new();
    content.set_child(Some(&shape));
    content.add_overlay(&body);
    content.set_measure_overlay(&body, true);
    let pop = gtk::Popover::new();
    pop.add_css_class("rail-hover-label");
    pop.set_has_arrow(false);
    pop.set_child(Some(&content));
    pop.set_position(gtk::PositionType::Right);
    // Shown and hidden by the pointer alone: no grab, no focus, no clicks.
    pop.set_autohide(false);
    pop.set_can_focus(false);
    pop.set_can_target(false);
    pop.set_parent(row);
    // can_target alone leaves the popover's surface taking the pointer
    // where it reaches back over the row, which would flicker the label;
    // an empty input region lets the pointer through. GTK sets the region
    // at each layout, so it is cleared again after GTK's own handler.
    pop.connect_realize(|p| {
        if let Some(surface) = p.surface() {
            surface.connect_layout(|surface, _, _| {
                surface.set_input_region(&gtk::cairo::Region::create());
            });
        }
    });
    let motion = gtk::EventControllerMotion::new();
    let p = pop.clone();
    let r = row.downgrade();
    motion.connect_enter(move |_, _, _| {
        let Some(row) = r.upgrade() else { return };
        if menu_open(&row, &p) {
            return;
        }
        p.set_pointing_to(item_bounds(&row).as_ref());
        p.popup();
    });
    let p = pop.clone();
    motion.connect_leave(move |_| p.popdown());
    row.add_controller(motion);
    // Any press puts the label away: a pick moves on, a right click opens
    // the menu the label would sit on.
    let press = gtk::GestureClick::new();
    press.set_button(0);
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    let p = pop.clone();
    press.connect_pressed(move |_, _, _, _| p.popdown());
    row.add_controller(press);
    let p = pop.clone();
    row.connect_unmap(move |_| p.popdown());
    row.connect_destroy(move |_| pop.unparent());
}

/// Whether a menu of the row's, any popover besides its hover label, is open.
fn menu_open(row: &gtk::ListBoxRow, label: &gtk::Popover) -> bool {
    let mut child = row.first_child();
    while let Some(c) = child {
        if c.is::<gtk::Popover>() && c != *label.upcast_ref::<gtk::Widget>() && c.is_visible() {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

/// Where the circle lies in its row, with air either side for the label's
/// arrow.
fn item_bounds(row: &gtk::ListBoxRow) -> Option<gdk::Rectangle> {
    let overlay = row.child().and_downcast::<gtk::Overlay>()?;
    let item = overlay.child()?;
    let b = item.compute_bounds(row)?;
    let gap = LABEL_TIP_GAP - LABEL_SHADOW as f32;
    Some(gdk::Rectangle::new(
        (b.x() - gap) as i32,
        b.y() as i32,
        (b.width() + 2.0 * gap).ceil() as i32,
        b.height().ceil() as i32,
    ))
}

/// Where a menu on a strip item points: its arrow tip where the hover
/// label's is.
fn item_rect(row: &gtk::ListBoxRow) -> Option<gdk::Rectangle> {
    let overlay = row.child().and_downcast::<gtk::Overlay>()?;
    let item = overlay.child()?;
    let b = item.compute_bounds(row)?;
    let gap = LABEL_TIP_GAP + 1.0;
    Some(gdk::Rectangle::new(
        (b.x() - gap) as i32,
        b.y() as i32,
        (b.width() + 2.0 * gap).ceil() as i32,
        b.height().ceil() as i32,
    ))
}

/// The hover label's bubble and arrow as one outline, over a soft shadow.
fn draw_hover_shape(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let (w, h) = (f64::from(w), f64::from(h));
    let pad = LABEL_SHADOW + 0.5;
    let (tip, top, right, bottom) = (pad, pad, w - pad, h - pad);
    let left = tip + LABEL_ARROW_DEPTH;
    let r = 6.0_f64.min((bottom - top) / 2.0);
    let mid = h / 2.0;
    let half = LABEL_ARROW_HEIGHT / 2.0;
    let trace = |dy: f64| {
        cr.new_path();
        cr.move_to(left, mid - half + dy);
        cr.line_to(tip, mid + dy);
        cr.line_to(left, mid + half + dy);
        cr.arc_negative(left + r, bottom - r + dy, r, PI, FRAC_PI_2);
        cr.arc_negative(right - r, bottom - r + dy, r, FRAC_PI_2, 0.0);
        cr.arc_negative(right - r, top + r + dy, r, 0.0, -FRAC_PI_2);
        cr.arc_negative(left + r, top + r + dy, r, -FRAC_PI_2, -PI);
        cr.close_path();
    };
    trace(1.0);
    let shade = if adw::StyleManager::default().is_dark() { 0.04 } else { 0.02 };
    cr.set_source_rgba(0.0, 0.0, 0.0, shade);
    for i in (1..=LABEL_SHADOW as i32).rev() {
        cr.set_line_width(2.0 * f64::from(i));
        let _ = cr.stroke_preserve();
    }
    trace(0.0);
    let fill = area.color();
    cr.set_source_rgba(
        f64::from(fill.red()),
        f64::from(fill.green()),
        f64::from(fill.blue()),
        f64::from(fill.alpha()),
    );
    let _ = cr.fill_preserve();
    let edge = area
        .ancestor(gtk::Popover::static_type())
        .map_or_else(|| area.color(), |p| p.color());
    cr.set_source_rgba(
        f64::from(edge.red()),
        f64::from(edge.green()),
        f64::from(edge.blue()),
        f64::from(edge.alpha()) * 0.15,
    );
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}
