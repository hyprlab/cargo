//! Restarting into an update: a helper process waits for the running
//! instance to let go of its D-Bus name, then becomes the new one. Inside
//! Flatpak it cannot simply be spawned, since the sandbox goes with the
//! process that started it: the bus activates it instead, from the service
//! file tools/install-data.sh exports, in a sandbox of the newest build.

use std::path::PathBuf;

use gtk::gio;
use gtk::glib::prelude::ToVariant;

/// The helper's command-line flag.
pub const FLAG: &str = "--restart-helper";

/// The helper's D-Bus name inside Flatpak, under the app ID as Flatpak
/// requires of an exported service.
fn service_name() -> String {
    format!("{}.Restart", crate::APP_ID)
}

/// Start the helper that brings the app back, then call `done` with
/// whether it is in place. The caller quits only on `Ok`, so a failed
/// attempt leaves the app running rather than gone.
pub fn launch(done: impl FnOnce(Result<(), String>) + 'static) {
    if !std::path::Path::new("/.flatpak-info").exists() {
        done(spawn_helper());
        return;
    }
    let conn = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(conn) => conn,
        Err(e) => return done(Err(e.to_string())),
    };
    conn.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "StartServiceByName",
        Some(&(service_name(), 0u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        15_000,
        gio::Cancellable::NONE,
        move |reply| {
            done(match reply.map(|r| r.get::<(u32,)>()) {
                // 1: started, 2: running already. Either way a helper is up.
                Ok(Some((1 | 2,))) => Ok(()),
                Ok(other) => Err(format!("unexpected StartServiceByName reply {other:?}")),
                Err(e) => Err(e.to_string()),
            })
        },
    );
}

/// What running Cargo again means for this install. From an AppImage it is
/// the bundle, never `current_exe()`: that path is inside the runtime's
/// temporary mount, which goes as this process exits.
fn relaunch_path() -> Result<PathBuf, String> {
    match crate::updates::appimage_bundle() {
        Some(bundle) => Ok(bundle),
        None => std::env::current_exe().map_err(|e| e.to_string()),
    }
}

/// Outside Flatpak: run this binary again as a detached helper.
fn spawn_helper() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(relaunch_path()?)
        .arg(FLAG)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The helper's whole life: own the service name (so a bus activation
/// completes), wait for the app to release its own name, then exec a new
/// instance in this process. Inside Flatpak that keeps the helper's
/// sandbox alive as the app's.
pub fn run_helper() -> ! {
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};
    let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    if let Some(conn) = &conn {
        let _ = conn.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(service_name(), 4u32).to_variant()), // DO_NOT_QUEUE
            None,
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        );
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    // A moment for the app to start quitting before the first look.
    std::thread::sleep(Duration::from_millis(300));
    while conn.as_ref().is_some_and(app_running) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(conn);
    let exe = relaunch_path().unwrap_or_else(|_| PathBuf::from(crate::updates::PACKAGE));
    // A one-off capture's switches must not carry over into the instance
    // that comes back.
    let mut command = std::process::Command::new(exe);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().contains("SHOWCASE") {
            command.env_remove(key);
        }
    }
    let err = command.exec();
    eprintln!("cargo-ftp: restart failed: {err}");
    std::process::exit(1);
}

/// Whether the running instance still holds the app's name on the bus.
fn app_running(conn: &gio::DBusConnection) -> bool {
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(crate::APP_ID,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|v| v.get::<(bool,)>())
    .is_some_and(|(owned,)| owned)
}
