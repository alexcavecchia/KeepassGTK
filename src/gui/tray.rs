//! Minimal StatusNotifierItem tray icon plus a `com.canonical.dbusmenu`
//! menu, implemented directly on top of GIO so that no extra crates are
//! required by the (offline) Flatpak build.
//!
//! GNOME Shell does not display legacy tray icons by itself; the AppIndicator
//! or "Tray Icons: Reloaded" extension provides the StatusNotifierWatcher.
//! When no watcher is present registration is skipped silently, and the
//! Quick Settings toggle remains the primary way to reach a hidden window.
//!
//! On GNOME the bundled KeepassGTK Shell extension draws the same icon in the
//! System Status Area, so this module stays inactive there
//! ([`crate::core::desktop::uses_legacy_tray`]). If the extension is not
//! enabled the legacy tray is used as a fallback.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::glib::variant::ToVariant;

use crate::core::{config, db, desktop};

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";

const MENU_PATH: &str = "/MenuBar";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

const ITEM_ID_TOGGLE: i32 = 1;
const ITEM_ID_LOCK: i32 = 2;
const ITEM_ID_SEPARATOR: i32 = 3;
const ITEM_ID_QUIT: i32 = 4;

/// Symbols shown in the tray instead of the application icon so the database
/// state is readable at a glance: crossed circle when locked, check when
/// unlocked. Both names come from the Adwaita icon theme.
const ICON_LOCKED: &str = "changes-prevent-symbolic";
const ICON_UNLOCKED: &str = "changes-allow-symbolic";

const ITEM_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate">
      <arg type="i" direction="in"/>
      <arg type="i" direction="in"/>
    </method>
    <method name="SecondaryActivate">
      <arg type="i" direction="in"/>
      <arg type="i" direction="in"/>
    </method>
    <method name="ContextMenu">
      <arg type="i" direction="in"/>
      <arg type="i" direction="in"/>
    </method>
    <method name="Scroll">
      <arg type="i" direction="in"/>
      <arg type="s" direction="in"/>
    </method>
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionMovieName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewOverlayIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus">
      <arg type="s"/>
    </signal>
  </interface>
</node>
"#;

const MENU_XML: &str = r#"
<node>
  <interface name="com.canonical.dbusmenu">
    <method name="GetLayout">
      <arg type="i" direction="in"/>
      <arg type="i" direction="in"/>
      <arg type="as" direction="in"/>
      <arg type="u" direction="out"/>
      <arg type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg type="ai" direction="in"/>
      <arg type="as" direction="in"/>
      <arg type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg type="i" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="v" direction="in"/>
      <arg type="u" direction="in"/>
    </method>
    <method name="EventGroup">
      <arg type="a(isvu)" direction="in"/>
      <arg type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg type="i" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg type="ai" direction="in"/>
      <arg type="ai" direction="out"/>
      <arg type="ai" direction="out"/>
    </method>
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <signal name="ItemsPropertiesUpdated">
      <arg type="a(ia{sv})"/>
      <arg type="a(ias)"/>
    </signal>
    <signal name="LayoutUpdated">
      <arg type="u"/>
      <arg type="i"/>
    </signal>
  </interface>
</node>
"#;

pub struct Actions {
    pub toggle: Rc<dyn Fn()>,
    pub lock: Rc<dyn Fn()>,
    pub quit: Rc<dyn Fn()>,
}

struct Tray {
    conn: gio::DBusConnection,
    service: String,
    registered: bool,
}

thread_local! {
    static ACTIONS: RefCell<Option<Rc<Actions>>> = const { RefCell::new(None) };
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    /// Last lock state the tray advertised, so `NewIcon` is only emitted on a
    /// real transition and not on every poll.
    static LAST_OPEN: Cell<Option<bool>> = const { Cell::new(None) };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn name_has_owner(conn: &gio::DBusConnection, name: &str) -> bool {
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        None::<&gio::Cancellable>,
    )
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
    .map(|(owned,)| owned)
    .unwrap_or(false)
}

fn request_name(conn: &gio::DBusConnection, name: &str) -> bool {
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(name, 0u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        None::<&gio::Cancellable>,
    )
    .ok()
    .and_then(|reply| reply.get::<(u32,)>())
    .map(|(code,)| code == 1 || code == 4)
    .unwrap_or(false)
}

fn empty_pixmaps() -> glib::Variant {
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("(iiay)").unwrap(),
        std::iter::empty::<glib::Variant>(),
    )
}

fn empty_string_array() -> glib::Variant {
    glib::Variant::array_from_iter::<String>(std::iter::empty())
}

fn empty_i32_array() -> glib::Variant {
    glib::Variant::array_from_iter::<i32>(std::iter::empty())
}

fn tooltip() -> glib::Variant {
    glib::Variant::tuple_from_iter([
        "".to_variant(),
        empty_pixmaps(),
        "KeepassGTK".to_variant(),
        crate::i18n::tr("Password manager").to_variant(),
    ])
}

/// Symbolic icon name for the current database state.
fn state_icon() -> &'static str {
    if db::is_open() {
        ICON_UNLOCKED
    } else {
        ICON_LOCKED
    }
}

/// Tell the watcher that the icon changed when the database is locked or
/// unlocked, so it re-reads `IconName` instead of showing a stale state.
fn refresh_state() {
    let open = db::is_open();
    let changed = LAST_OPEN.with(|last| {
        let changed = last.get() != Some(open);
        last.set(Some(open));
        changed
    });
    if !changed {
        return;
    }
    TRAY.with(|tray| {
        if let Some(tray) = tray.borrow().as_ref() {
            let _ = tray
                .conn
                .emit_signal(None, ITEM_PATH, ITEM_IFACE, "NewIcon", None);
        }
    });
}

// ---------------------------------------------------------------------------
// DBusMenu layout
// ---------------------------------------------------------------------------

fn item_props(label: &str, enabled: bool) -> HashMap<String, glib::Variant> {
    let mut props = HashMap::new();
    props.insert("label".to_string(), label.to_variant());
    props.insert("enabled".to_string(), enabled.to_variant());
    props.insert("visible".to_string(), true.to_variant());
    props
}

/// Builds an `av` array of `(ia{sv}av)` layout nodes.
///
/// Each child must be wrapped in a variant (`v`), but
/// `array_from_iter::<glib::Variant>` builds an `av` array whose element type
/// is `v` and therefore panics when handed a bare layout node.
fn layout_children(children: Vec<glib::Variant>) -> glib::Variant {
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("v").unwrap(),
        children.iter().map(glib::Variant::from_variant),
    )
}

fn menu_item(id: i32, label: &str, enabled: bool) -> glib::Variant {
    glib::Variant::tuple_from_iter([
        id.to_variant(),
        item_props(label, enabled).to_variant(),
        layout_children(Vec::new()),
    ])
}

fn separator(id: i32) -> glib::Variant {
    let mut props = HashMap::new();
    props.insert("type".to_string(), "separator".to_variant());
    glib::Variant::tuple_from_iter([
        id.to_variant(),
        props.to_variant(),
        layout_children(Vec::new()),
    ])
}

fn root_layout() -> glib::Variant {
    let open = db::is_open();
    let children = vec![
        menu_item(ITEM_ID_TOGGLE, crate::i18n::tr("Toggle Window"), true),
        menu_item(ITEM_ID_LOCK, crate::i18n::tr("Lock All Databases"), open),
        separator(ITEM_ID_SEPARATOR),
        menu_item(ITEM_ID_QUIT, crate::i18n::tr("Quit"), true),
    ];

    let mut props = HashMap::new();
    props.insert(
        "children-display".to_string(),
        "submenu".to_variant(),
    );

    glib::Variant::tuple_from_iter([
        0i32.to_variant(),
        props.to_variant(),
        layout_children(children),
    ])
}

fn group_properties() -> glib::Variant {
    let open = db::is_open();
    let mut rows = Vec::new();
    for (id, label, enabled) in [
        (ITEM_ID_TOGGLE, crate::i18n::tr("Toggle Window"), true),
        (ITEM_ID_LOCK, crate::i18n::tr("Lock All Databases"), open),
        (ITEM_ID_QUIT, crate::i18n::tr("Quit"), true),
    ] {
        rows.push(glib::Variant::tuple_from_iter([
            id.to_variant(),
            item_props(label, enabled).to_variant(),
        ]));
    }
    let mut separator_props = HashMap::new();
    separator_props.insert("type".to_string(), "separator".to_variant());
    rows.push(glib::Variant::tuple_from_iter([
        ITEM_ID_SEPARATOR.to_variant(),
        separator_props.to_variant(),
    ]));
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("(ia{sv})").unwrap(),
        rows,
    )
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

fn register_with_watcher() -> bool {
    let Some((conn, service)) = TRAY.with(|tray| {
        tray.borrow()
            .as_ref()
            .map(|tray| (tray.conn.clone(), tray.service.clone()))
    }) else {
        return false;
    };

    let already = TRAY.with(|tray| {
        tray.borrow()
            .as_ref()
            .map(|tray| tray.registered)
            .unwrap_or(false)
    });
    if already {
        return true;
    }
    if !name_has_owner(&conn, WATCHER_NAME) {
        return false;
    }

    let ok = conn
        .call_sync(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            WATCHER_IFACE,
            "RegisterStatusNotifierItem",
            Some(&(service.clone(),).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            None::<&gio::Cancellable>,
        )
        .is_ok();

    if ok {
        TRAY.with(|tray| {
            if let Some(tray) = tray.borrow_mut().as_mut() {
                tray.registered = true;
            }
        });
    }
    ok
}

fn unregister_with_watcher() {
    let Some((conn, service, registered)) = TRAY.with(|tray| {
        tray.borrow().as_ref().map(|tray| {
            (
                tray.conn.clone(),
                tray.service.clone(),
                tray.registered,
            )
        })
    }) else {
        return;
    };
    if !registered {
        return;
    }

    let _ = conn.call_sync(
        Some(WATCHER_NAME),
        WATCHER_PATH,
        WATCHER_IFACE,
        "UnregisterStatusNotifierItem",
        Some(&(service,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
    );
    TRAY.with(|tray| {
        if let Some(tray) = tray.borrow_mut().as_mut() {
            tray.registered = false;
        }
    });
}

fn setup_if_needed() -> bool {
    let exists = TRAY.with(|tray| tray.borrow().is_some());
    if exists {
        return true;
    }

    let Some(actions) = ACTIONS.with(|actions| actions.borrow().clone()) else {
        return false;
    };

    let conn = match gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) {
        Ok(conn) => conn,
        Err(_) => return false,
    };

    let service = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    if !request_name(&conn, &service) {
        return false;
    }

    let item_node = match gio::DBusNodeInfo::for_xml(ITEM_XML) {
        Ok(node) => node,
        Err(_) => return false,
    };
    let Some(item_iface) = item_node.lookup_interface(ITEM_IFACE) else {
        return false;
    };

    let item_actions = actions.clone();
    let item_registration = conn
        .register_object(ITEM_PATH, &item_iface)
        .method_call(
            move |_conn, _sender, _path, _iface, method, _params, invocation| {
                match method {
                    "Activate" | "SecondaryActivate" => (item_actions.toggle)(),
                    _ => {}
                }
                invocation.return_value(None);
            },
        )
        .property(
            move |_conn, _sender, _path, _iface, property| match property {
                "Category" => "ApplicationStatus".to_variant(),
                "Id" => "keepassgtk".to_variant(),
                "Title" => "KeepassGTK".to_variant(),
                "Status" => "Active".to_variant(),
                "WindowId" => 0i32.to_variant(),
                "IconName" => state_icon().to_variant(),
                "IconPixmap" | "OverlayIconPixmap" | "AttentionIconPixmap" => empty_pixmaps(),
                "OverlayIconName" | "AttentionIconName" | "AttentionMovieName" => {
                    "".to_variant()
                }
                "ToolTip" => tooltip(),
                "ItemIsMenu" => false.to_variant(),
                "Menu" => glib::variant::ObjectPath::try_from(MENU_PATH)
                    .unwrap()
                    .to_variant(),
                _ => ().to_variant(),
            },
        )
        .build();
    if item_registration.is_err() {
        return false;
    }

    let menu_node = match gio::DBusNodeInfo::for_xml(MENU_XML) {
        Ok(node) => node,
        Err(_) => return false,
    };
    let Some(menu_iface) = menu_node.lookup_interface(MENU_IFACE) else {
        return false;
    };

    let menu_actions = actions.clone();
    let menu_registration = conn
        .register_object(MENU_PATH, &menu_iface)
        .method_call(
            move |_conn, _sender, _path, _iface, method, params, invocation| {
                match method {
                    "GetLayout" => {
                        let reply = glib::Variant::tuple_from_iter([
                            1u32.to_variant(),
                            root_layout(),
                        ]);
                        invocation.return_value(Some(&reply));
                    }
                    "GetGroupProperties" => {
                        let reply = glib::Variant::tuple_from_iter([group_properties()]);
                        invocation.return_value(Some(&reply));
                    }
                    "GetProperty" => {
                        let value = if let Some((id, name)) =
                            params.get::<(i32, String)>()
                        {
                            let props = item_props(
                                match id {
                                    ITEM_ID_TOGGLE => crate::i18n::tr("Toggle Window"),
                                    ITEM_ID_LOCK => crate::i18n::tr("Lock All Databases"),
                                    ITEM_ID_QUIT => crate::i18n::tr("Quit"),
                                    _ => "",
                                },
                                id != ITEM_ID_LOCK || db::is_open(),
                            );
                            props.get(&name).cloned().unwrap_or(().to_variant())
                        } else {
                            ().to_variant()
                        };
                        let reply = glib::Variant::tuple_from_iter([
                            glib::Variant::from_variant(&value),
                        ]);
                        invocation.return_value(Some(&reply));
                    }
                    "Event" => {
                        if let Some((id, event, _data, _timestamp)) =
                            params.get::<(i32, String, glib::Variant, u32)>()
                        {
                            if event == "clicked" || event == "activate" {
                                match id {
                                    ITEM_ID_TOGGLE => (menu_actions.toggle)(),
                                    ITEM_ID_LOCK => (menu_actions.lock)(),
                                    ITEM_ID_QUIT => (menu_actions.quit)(),
                                    _ => {}
                                }
                            }
                        }
                        invocation.return_value(None);
                    }
                    "EventGroup" => {
                        let reply = glib::Variant::tuple_from_iter([empty_i32_array()]);
                        invocation.return_value(Some(&reply));
                    }
                    "AboutToShow" => {
                        let reply = glib::Variant::tuple_from_iter([true.to_variant()]);
                        invocation.return_value(Some(&reply));
                    }
                    "AboutToShowGroup" => {
                        let reply = glib::Variant::tuple_from_iter([
                            empty_i32_array(),
                            empty_i32_array(),
                        ]);
                        invocation.return_value(Some(&reply));
                    }
                    _ => invocation.return_value(None),
                }
            },
        )
        .property(
            move |_conn, _sender, _path, _iface, property| match property {
                "Version" => 3u32.to_variant(),
                "TextDirection" => "ltr".to_variant(),
                "Status" => "normal".to_variant(),
                "IconThemePath" => empty_string_array(),
                _ => ().to_variant(),
            },
        )
        .build();
    if menu_registration.is_err() {
        return false;
    }

    TRAY.with(|tray| {
        *tray.borrow_mut() = Some(Tray {
            conn,
            service,
            registered: false,
        });
    });
    true
}

/// Stores the tray callbacks, creates the icon when enabled and starts the
/// state refresh timers.
pub fn init(actions: Rc<Actions>) {
    ACTIONS.with(|slot| *slot.borrow_mut() = Some(actions));
    apply_config();
    refresh_state();

    // The tray watcher is often started after the application at login, so a
    // cheap periodic retry keeps the icon appearing without delaying startup.
    glib::timeout_add_seconds_local(10, || {
        if config::load().show_tray_icon {
            apply_config();
        }
        glib::ControlFlow::Continue
    });

    // The database can be unlocked/locked from the window, the tray menu, the
    // Secret Service or the quick settings toggle; a one-second poll keeps the
    // symbolic icon in sync without wiring every call site.
    glib::timeout_add_seconds_local(1, || {
        refresh_state();
        glib::ControlFlow::Continue
    });
}

/// Creates or removes the tray icon according to the configuration and the
/// desktop environment.
pub fn apply_config() {
    // The GNOME Shell extension owns the status icon on GNOME; registering the
    // legacy item as well would show a second, duplicate icon.
    if config::load().show_tray_icon && desktop::uses_legacy_tray() {
        if setup_if_needed() {
            register_with_watcher();
        }
    } else {
        unregister_with_watcher();
    }
}
