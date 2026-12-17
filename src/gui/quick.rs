//! D-Bus service consumed by the bundled GNOME Shell extension.
//!
//! The service name only exists while KeepassGTK is running, which lets the
//! extension render the "disabled" state when the application is not loaded.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::glib::variant::ToVariant;

use crate::core::db;

pub const BUS_NAME: &str = "io.github.keepassgtk.KeepassGTK.Quick";
pub const OBJECT_PATH: &str = "/io/github/keepassgtk/KeepassGTK/Quick";

const XML: &str = r#"
<node>
  <interface name="io.github.keepassgtk.KeepassGTK.Quick">
    <method name="GetState">
      <arg type="s" direction="out"/>
    </method>
    <method name="ShowWindow"/>
    <method name="Lock"/>
    <method name="Unlock"/>
    <method name="Quit"/>
    <property name="State" type="s" access="read"/>
    <signal name="StateChanged">
      <arg type="s"/>
    </signal>
  </interface>
</node>
"#;

pub struct Actions {
    pub show: Rc<dyn Fn()>,
    pub lock: Rc<dyn Fn()>,
    pub unlock: Rc<dyn Fn()>,
    pub quit: Rc<dyn Fn()>,
}

/// Current state reported to the GNOME Shell extension: `unlocked` or
/// `locked`.
pub fn state() -> &'static str {
    if db::is_open() {
        "unlocked"
    } else {
        "locked"
    }
}

/// Registers the Quick Settings service on the session bus.
///
/// Returns `false` when the session bus is unavailable, but the GUI can keep
/// running normally in that case.
pub fn init(actions: Rc<Actions>) -> bool {
    let conn = match gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) {
        Ok(conn) => conn,
        Err(_) => return false,
    };

    let request = conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(BUS_NAME, 0u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        None::<&gio::Cancellable>,
    );
    let owned = request
        .ok()
        .and_then(|reply| reply.get::<(u32,)>())
        .map(|(code,)| code == 1 || code == 4)
        .unwrap_or(false);
    if !owned {
        return false;
    }

    let node = match gio::DBusNodeInfo::for_xml(XML) {
        Ok(node) => node,
        Err(_) => return false,
    };
    let Some(iface) = node.lookup_interface(BUS_NAME) else {
        return false;
    };

    let registered = conn
        .register_object(OBJECT_PATH, &iface)
        .method_call(
            move |_conn, _sender, _path, _iface, method, _params, invocation| match method {
                "GetState" => invocation.return_value(Some(&(state(),).to_variant())),
                "ShowWindow" => {
                    (actions.show)();
                    invocation.return_value(None);
                }
                "Lock" => {
                    (actions.lock)();
                    invocation.return_value(None);
                }
                "Unlock" => {
                    (actions.unlock)();
                    invocation.return_value(None);
                }
                "Quit" => {
                    (actions.quit)();
                    invocation.return_value(None);
                }
                _ => invocation.return_value(None),
            },
        )
        .property(
            move |_conn, _sender, _path, _iface, property| match property {
                "State" => state().to_variant(),
                _ => ().to_variant(),
            },
        )
        .build();

    if registered.is_err() {
        return false;
    }

    // The extension could connect after a state transition happened, in which
    // case a signal would be missed. It asks for `GetState` on startup, and
    // this watcher emits `StateChanged` for every later transition.
    let last = Rc::new(Cell::new(db::is_open()));
    let conn = conn.clone();
    glib::timeout_add_seconds_local(1, move || {
        let now = db::is_open();
        if now != last.get() {
            last.set(now);
            let value = if now { "unlocked" } else { "locked" };
            let _ = conn.emit_signal(
                None,
                OBJECT_PATH,
                BUS_NAME,
                "StateChanged",
                Some(&(value,).to_variant()),
            );
        }
        glib::ControlFlow::Continue
    });

    true
}
