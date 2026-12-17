//! `GApplication` lifecycle.
//!
//! Builds the Adwaita application, binds the IPC and browser sockets in the
//! `startup` signal (primary instance only) and routes `activate` to the
//! `win.app_foreground` action so tray, dock, D-Bus activation and a second
//! launch all enforce the UI lock before showing the database.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use libadwaita as adw;

/// Set when the process was started by the autostart entry (or the keyring
/// daemon) with `--minimized`: the window is built and kept alive, but it is
/// not presented until the user asks for it (tray, Quick Settings or a second
/// launch of the app).
static START_MINIMIZED: AtomicBool = AtomicBool::new(false);

/// When a background start happened. Activations forwarded by a second
/// instance while autostart and the keyring daemon race to launch the app must
/// not pop the window, but an explicit launcher click afterwards should.
static STARTED_AT: OnceLock<Instant> = OnceLock::new();

const ACTIVATION_GRACE: Duration = Duration::from_secs(5);

/// Records that the process was started with `--minimized` and when, so
/// activations during the autostart grace period do not pop the window.
pub fn set_start_minimized(minimized: bool) {
    START_MINIMIZED.store(minimized, Ordering::SeqCst);
    let _ = STARTED_AT.set(Instant::now());
}

fn start_minimized() -> bool {
    START_MINIMIZED.load(Ordering::SeqCst)
}

/// True when an activation should bring the window to the foreground.
fn activation_presents(window: &gtk4::Window) -> bool {
    if !start_minimized() || window.is_visible() {
        return true;
    }
    STARTED_AT
        .get()
        .map(|started| started.elapsed() > ACTIVATION_GRACE)
        .unwrap_or(true)
}

/// Builds the Adwaita application and connects its lifecycle signals
/// (`startup`, `activate`, `shutdown`).
pub fn build_app() -> adw::Application {
    let app = adw::Application::builder()
        .application_id("io.github.keepassgtk.KeepassGTK")
        .build();
    // `startup` only runs in the primary instance, i.e. the one that owns the
    // application bus name. Binding the sockets here (instead of in `main`)
    // keeps a losing secondary instance from unlinking and replacing them.
    app.connect_startup(|_| {
        crate::core::ipc::start_server();
        crate::browser::start_server();
    });
    app.connect_activate(|app| {
        crate::gui::preferences::apply_saved_theme();
        crate::gui::style::install();
        if let Some(display) = gtk4::gdk::Display::default() {
            let theme = gtk4::IconTheme::for_display(&display);
            crate::core::simple_icons::prepare(&theme);
            theme.add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons"));
        }
        if let Some(win) = app.windows().first() {
            if activation_presents(win) {
                // Route through the window action when available so the UI
                // lock is asked again on every foreground activation (dock
                // icon, launcher, single-instance forwarding).
                if win.activate_action("win.app_foreground", None).is_err() {
                    win.set_visible(true);
                    win.present();
                }
            }
            return;
        }
        let win = crate::gui::window::build_window(app);
        // The window is already fully wired (tray, Quick Settings, IPC) at this
        // point; presenting it is only skipped for background starts.
        if !start_minimized() {
            win.present();
        }
    });
    app
}
