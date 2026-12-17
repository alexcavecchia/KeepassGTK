//! Desktop environment detection.
//!
//! KeepassGTK exposes its state in two different ways:
//!
//! * on GNOME the bundled Shell extension draws the same symbolic icon in the
//!   *System Status Area* (plus a toggle in Quick Settings). The application
//!   keeps running in the background and the legacy tray icon is skipped, so
//!   two icons never appear at once;
//! * everywhere else the legacy StatusNotifierItem tray is used, provided the
//!   desktop (or a Shell extension such as AppIndicator Support) offers a
//!   watcher.
//!
//! When GNOME is detected but the extension is not installed/enabled, the
//! legacy tray is used as a fallback so a hidden window can still be reopened
//! from the AppIndicator icon.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gtk4::gio;
use gtk4::glib;
use gtk4::glib::variant::ToVariant;

/// UUID of the extension shipped in `gnome-extension/`.
pub const GNOME_EXTENSION_UUID: &str = "keepassgtk@keepassgtk.github.io";

/// While the extension is disabled the tray retry loop asks again at this
/// interval, so enabling it later is noticed without restarting the app.
const EXTENSION_RETRY: Duration = Duration::from_secs(60);

fn session_bus() -> Option<gio::DBusConnection> {
    gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()
}

fn name_has_owner(conn: &gio::DBusConnection, name: &str) -> bool {
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        500,
        None::<&gio::Cancellable>,
    )
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
    .map(|(owned,)| owned)
    .unwrap_or(false)
}

/// GNOME Shell owns `org.gnome.Shell` on the session bus for the whole
/// session. The environment variable is only a fallback for the (unusual)
/// case where the bus call fails.
fn detect_gnome() -> bool {
    if let Some(conn) = session_bus() {
        if name_has_owner(&conn, "org.gnome.Shell") {
            return true;
        }
    }
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|desktop| {
            desktop
                .split(':')
                .any(|part| part.eq_ignore_ascii_case("gnome"))
        })
        .unwrap_or(false)
}

/// True when the current session is GNOME Shell.
pub fn is_gnome() -> bool {
    static GNOME: OnceLock<bool> = OnceLock::new();
    *GNOME.get_or_init(detect_gnome)
}

fn query_extension_enabled() -> bool {
    let Some(conn) = session_bus() else {
        return false;
    };
    // On GNOME 48+ this name is an activatable service (`gjs -m
    // /usr/share/gnome-shell/org.gnome.Shell.Extensions`), so auto-start is
    // required; it is the same service the Extensions app talks to.
    let reply = conn.call_sync(
        Some("org.gnome.Shell.Extensions"),
        "/org/gnome/Shell/Extensions",
        "org.gnome.Shell.Extensions",
        "ListExtensions",
        None,
        None,
        gio::DBusCallFlags::NONE,
        1000,
        None::<&gio::Cancellable>,
    );
    let Ok(reply) = reply else {
        return false;
    };
    let Some((extensions,)) =
        reply.get::<(HashMap<String, HashMap<String, glib::Variant>>,)>()
    else {
        return false;
    };
    extensions
        .get(GNOME_EXTENSION_UUID)
        .and_then(|props| props.get("enabled"))
        .and_then(|value| value.get::<bool>())
        .unwrap_or(false)
}

/// True when the KeepassGTK Shell extension is enabled in the current GNOME
/// session.
///
/// A positive answer is trusted for the rest of the run. A negative one is
/// re-checked every `EXTENSION_RETRY` so enabling the extension later takes
/// effect, but the application keeps the legacy tray in the meantime.
pub fn gnome_extension_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static LAST_CHECK: Mutex<Option<Instant>> = Mutex::new(None);

    if ENABLED.get() == Some(&true) {
        return true;
    }
    if let Ok(last) = LAST_CHECK.lock() {
        if let Some(at) = *last {
            if at.elapsed() < EXTENSION_RETRY {
                return ENABLED.get().copied().unwrap_or(false);
            }
        }
    }

    let enabled = query_extension_enabled();
    if enabled {
        let _ = ENABLED.set(true);
    }
    if let Ok(mut last) = LAST_CHECK.lock() {
        *last = Some(Instant::now());
    }
    enabled
}

/// True when the Shell extension provides the status icon, so the legacy
/// StatusNotifierItem tray must stay out of the way.
pub fn uses_gnome_status_area() -> bool {
    is_gnome() && gnome_extension_enabled()
}

/// True when the application should register the legacy tray icon.
pub fn uses_legacy_tray() -> bool {
    !uses_gnome_status_area()
}
