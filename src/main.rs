//! KeepassGTK: a KeePassXC-compatible password manager with a GTK4/LibAdwaita
//! interface.
//!
//! `main` handles the command line, initializes gettext and libadwaita and
//! starts the [`gui::app`] `GApplication`. The database ( [`core::db`] ),
//! configuration ([`core::config`] ), TOTP engine ([`core::totp`] ) and the
//! import/export formats ( [`mod@format`] ) are independent of the GUI; the native
//! messaging host is the separate `keepassgtk-proxy` binary in `src/bin`.

mod autotype;
mod browser;
mod cli;
mod core;
mod crypto;
mod format;
mod gui;
mod i18n;
mod icons;
mod keys;
mod networking;
mod passkeys;
mod qrcode;
mod sshagent;
mod streams;

const APP_ID: &str = "io.github.keepassgtk.KeepassGTK";

/// True when the single instance is already running and owns the app bus name.
fn primary_instance_running() -> bool {
    use gtk4::gio;
    use gtk4::glib::variant::ToVariant;
    let Ok(connection) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(APP_ID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            1000,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .map(|(owned,)| owned)
        .unwrap_or(false)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().skip(1).any(|arg| arg == "--minimized");
    // A background start (autostart, PAM/keyring activation) must not pop the
    // window of an instance that is already running: forwarding the activation
    // would make the existing window visible.
    if start_minimized && primary_instance_running() {
        return;
    }
    // `--minimized` is consumed here so GApplication's option parser never sees
    // it. A normal activation (no flag) is still forwarded to the running
    // instance, which presents the window as the user expects.
    let args: Vec<String> = args
        .into_iter()
        .filter(|arg| arg != "--minimized")
        .collect();
    if cli::run_cli(&args) { return; }
    i18n::init();
    libadwaita::init().expect("Failed to initialize libadwaita");
    core::config::sync_autostart(&core::config::load());
    // The IPC and browser sockets are started from GApplication's `startup`
    // signal, so only the primary instance ever binds them. Unlinking them here
    // let a second, short-lived instance steal the path from the running app.
    gui::app::set_start_minimized(start_minimized);
    let app = gui::app::build_app();
    use gtk4::gio::prelude::ApplicationExtManual;
    app.run_with_args(&args);
}
