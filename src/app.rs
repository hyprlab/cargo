//! The application: one window, the stylesheet, and the loop that hands
//! the runtime's events to the window.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::ui::window::Win;

pub fn run() -> glib::ExitCode {
    // Started by Restart Now to bring the app back once it is gone.
    if std::env::args().any(|a| a == crate::restart::FLAG) {
        crate::restart::run_helper();
    }
    crate::i18n::init();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("CARGO_FTP_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    let events = Rc::new(RefCell::new(Some(crate::runtime::init())));
    let app = adw::Application::builder()
        .application_id(crate::APP_ID)
        // The bundled icons live under /co/hyprlab/Cargo on either channel;
        // the beta's app ID would otherwise derive a base they are not under.
        .resource_base_path("/co/hyprlab/Cargo")
        .build();
    gio::resources_register_include!("cargo.gresource").expect("the bundled resources load");
    app.connect_startup(|app| {
        if let Some(display) = gdk::Display::default() {
            gtk::IconTheme::for_display(&display).add_resource_path("/co/hyprlab/Cargo/icons");
        }
        gtk::Window::set_default_icon_name(crate::APP_ID);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("styles.css"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        crate::ui::prefs::apply_color_scheme_now();
        crate::ui::fractional_edges::install();
        crate::ui::preview::clear_cache();
        let quit = gio::SimpleAction::new("quit", None);
        let a = app.clone();
        // Closing the windows, not quitting outright: the main window asks
        // first while transfers run, and the app ends with its last window.
        quit.connect_activate(move |_, _| {
            for w in a.windows() {
                w.close();
            }
        });
        app.add_action(&quit);
    });
    app.connect_activate(move |app| {
        if let Some(w) = app.active_window() {
            w.present();
            return;
        }
        let win = Win::new(app);
        if let Some(rx) = events.borrow_mut().take() {
            let w = win.clone();
            glib::spawn_future_local(async move {
                while let Ok(ev) = rx.recv().await {
                    w.handle_event(ev);
                }
            });
        }
        win.window.present();
        // Drawing the rail's circles loads the emoji font for any site that
        // shows one; the circles keep only pixels, so the font can go.
        glib::timeout_add_local_once(std::time::Duration::from_secs(3), crate::ui::emoji::release);
        crate::ui::showcase::arm(&win);
    });
    app.run()
}
