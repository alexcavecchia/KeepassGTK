//! Main application window.
//!
//! Owns the header bar, the view stack (`welcome`, `unlock`, `main`, `ui_lock`),
//! the group tree, the entry list and the menus/actions. It also implements the
//! UI-lock policy: `show_window` and the `win.app_foreground` action lock the
//! interface whenever the window returns to the foreground, except while a
//! dialog of this same application is already open.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::gio;
use gtk4::glib;
use gtk4::glib::variant::ToVariant;
use libadwaita::prelude::*;
use libadwaita as adw;

use crate::core::db;
use crate::gui::clipboard;

/// Optional filters offered by the sidebar search, copied from Bazaar's
/// filter popover. All active filters must match (they narrow each other).
#[derive(Clone, Copy, Default)]
struct SearchFilters {
    expired: bool,
    weak: bool,
    passkey: bool,
    favorite: bool,
    attachment: bool,
}

impl SearchFilters {
    fn any(&self) -> bool {
        self.expired || self.weak || self.passkey || self.favorite || self.attachment
    }

    fn matches(&self, entry: &db::EntryInfo) -> bool {
        (!self.expired || entry.expires)
            && (!self.weak || db::password_is_weak(&entry.password))
            && (!self.passkey || entry.passkey)
            && (!self.favorite || entry.favorite)
            && (!self.attachment || entry.has_attachment)
    }
}

/// Rows selected in the sidebar. Groups are stored by path because that is
/// what the database operations use.
#[derive(Clone, Default)]
struct SelectedItems {
    entries: Vec<db::EntryInfo>,
    groups: Vec<String>,
}

/// In-app clipboard filled by the selection bar. Groups keep their path so a
/// paste can copy or move the whole subtree.
#[derive(Clone, Default)]
struct SelectionClipboard {
    cut: bool,
    entries: Vec<String>,
    groups: Vec<String>,
}

fn describe_selection(entries: usize, groups: usize) -> String {
    match (entries, groups) {
        (0, 0) => crate::i18n::tr("No items").to_string(),
        (entries, 0) => crate::i18n::tr_fmt("{} entry/entries", &[entries.to_string()]),
        (0, groups) => crate::i18n::tr_fmt("{} group/groups", &[groups.to_string()]),
        (entries, groups) => crate::i18n::tr_fmt(
            "{} entry/entries and {} group/groups",
            &[entries.to_string(), groups.to_string()],
        ),
    }
}

/// Subtitle shown in the content header for a group path.
// ---------------------------------------------------------------------------
// Small dialog helpers
// ---------------------------------------------------------------------------

fn show_error(parent: &adw::ApplicationWindow, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_close_response("ok");
    dialog.present(Some(parent));
}

fn show_info(parent: &adw::ApplicationWindow, heading: &str, body: &str) {
    show_error(parent, heading, body);
}

/// Registers a window action that runs `f` on activation (menu items).
fn add_action<F: Fn() + 'static>(window: &adw::ApplicationWindow, name: &str, f: F) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| f());
    window.add_action(&action);
}

/// Registers a window action carrying a string parameter (menu sub-items).
fn add_string_action<F: Fn(&str) + 'static>(
    window: &adw::ApplicationWindow,
    name: &str,
    f: F,
) {
    let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, parameter| {
        if let Some(value) = parameter.and_then(|value| value.get::<String>()) {
            f(&value);
        }
    });
    window.add_action(&action);
}

/// Registers a checkable window action. `f` receives the new state.
fn add_toggle_action<F: Fn(bool) + 'static>(
    window: &adw::ApplicationWindow,
    name: &str,
    initial: bool,
    f: F,
) {
    let action = gio::SimpleAction::new_stateful(name, None, &initial.to_variant());
    action.connect_change_state(move |action, state| {
        let active = state.and_then(|value| value.get::<bool>()).unwrap_or(false);
        action.set_state(&active.to_variant());
        f(active);
    });
    window.add_action(&action);
}

/// Registers a menu action that simply clicks an existing toolbar button.
fn bind_button(window: &adw::ApplicationWindow, name: &str, button: &gtk4::Button) {
    let button = button.clone();
    add_action(window, name, move || button.emit_clicked());
}

/// Registers a string-stateful (radio) action used by the theme submenu.
fn add_choice_action<F: Fn(&str) + 'static>(
    window: &adw::ApplicationWindow,
    name: &str,
    initial: &str,
    f: F,
) {
    let action = gio::SimpleAction::new_stateful(
        name,
        Some(glib::VariantTy::STRING),
        &initial.to_variant(),
    );
    action.connect_change_state(move |action, state| {
        if let Some(value) = state.and_then(|value| value.get::<String>()) {
            action.set_state(&value.to_variant());
            f(&value);
        }
    });
    window.add_action(&action);
}

/// A menu entry with an icon (`icon` may be empty).
fn menu_item(label: &str, action: &str, icon: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    if !icon.is_empty() {
        item.set_attribute_value("icon", Some(&icon.to_variant()));
    }
    item
}

/// A menu entry that calls a string action with `target`.
fn menu_item_target(
    label: &str,
    action: &str,
    target: &str,
    icon: &str,
) -> gio::MenuItem {
    let item = menu_item(label, action, icon);
    item.set_attribute_value("target", Some(&target.to_variant()));
    item
}

/// A submenu entry with an icon.
fn menu_submenu(label: &str, icon: &str, submenu: &gio::Menu) -> gio::MenuItem {
    let item = gio::MenuItem::new_submenu(Some(label), submenu);
    if !icon.is_empty() {
        item.set_attribute_value("icon", Some(&icon.to_variant()));
    }
    item
}

// ---------------------------------------------------------------------------
// Embedded pages
// ---------------------------------------------------------------------------

/// Adds (or replaces) a page in the main window's view stack and makes it the
/// visible child. The database settings, statistics, application settings and
/// password generator all live here, so they replace the main view inside the
/// same window instead of opening a separate one.
fn show_embedded_page(
    stack: &adw::ViewStack,
    name: &str,
    title: &str,
    page: &impl IsA<gtk4::Widget>,
) {
    if let Some(existing) = stack.child_by_name(name) {
        stack.remove(&existing);
    }
    stack.add_titled(page, Some(name), title);
    stack.set_visible_child_name(name);
}

/// Removes an embedded page and returns to the main view.
fn close_embedded_page(stack: &adw::ViewStack, name: &str) {
    if let Some(existing) = stack.child_by_name(name) {
        stack.remove(&existing);
    }
    stack.set_visible_child_name("main");
}

/// Human readable database name used in the header title.
fn database_name(path: &str) -> String {
    if path.is_empty() {
        return "KeepassGTK".to_string();
    }
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

/// Opens a GTK file chooser.
///
/// `gtk4::FileDialog` always delegates to the XDG desktop portal and does
/// nothing at all when the portal is missing, while `FileChooserNative` blocks
/// in the same situation. `FileChooserDialog` is rendered in-process by GTK
/// itself, so it works on every desktop, including bare X11 sessions.
#[allow(deprecated)]
pub(crate) fn choose_file<F, W>(
    parent: &W,
    title: &str,
    action: gtk4::FileChooserAction,
    accept: &str,
    current_name: Option<&str>,
    on_file: F,
) where
    F: FnOnce(std::path::PathBuf) + 'static,
    W: IsA<gtk4::Window>,
{
    let dialog = gtk4::FileChooserDialog::new(
        Some(title),
        Some(parent),
        action,
        &[
            (crate::i18n::tr("Cancel"), gtk4::ResponseType::Cancel),
            (accept, gtk4::ResponseType::Accept),
        ],
    );
    dialog.set_modal(true);
    dialog.set_default_response(gtk4::ResponseType::Accept);
    if let Some(name) = current_name {
        dialog.set_current_name(name);
    }
    let on_file = Rc::new(RefCell::new(Some(on_file)));
    dialog.connect_response(move |dialog, response| {
        if response == gtk4::ResponseType::Accept {
            if let Some(path) = dialog.file().and_then(|file| file.path()) {
                if let Some(callback) = on_file.borrow_mut().take() {
                    callback(path);
                }
            }
        }
        dialog.close();
    });
    dialog.present();
}

pub(crate) fn open_file<F, W>(parent: &W, title: &str, on_file: F)
where
    F: FnOnce(std::path::PathBuf) + 'static,
    W: IsA<gtk4::Window>,
{
    choose_file(
        parent,
        title,
        gtk4::FileChooserAction::Open,
        crate::i18n::tr("Open"),
        None,
        on_file,
    );
}

fn save_file<F>(parent: &adw::ApplicationWindow, title: &str, initial_name: &str, on_file: F)
where
    F: FnOnce(std::path::PathBuf) + 'static,
{
    choose_file(
        parent,
        title,
        gtk4::FileChooserAction::Save,
        crate::i18n::tr("Save"),
        Some(initial_name),
        on_file,
    );
}

fn select_folder<F>(parent: &adw::ApplicationWindow, title: &str, on_file: F)
where
    F: FnOnce(std::path::PathBuf) + 'static,
{
    choose_file(
        parent,
        title,
        gtk4::FileChooserAction::SelectFolder,
        crate::i18n::tr("Select"),
        None,
        on_file,
    );
}

fn confirm<F>(parent: &adw::ApplicationWindow, heading: &str, body: &str, on_ok: F)
where
    F: Fn() + 'static,
{
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    dialog.add_css_class("destructive-action");
    let on_ok = Rc::new(on_ok);
    let d = dialog.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        on_ok.as_ref()();
        d.close();
    });
    dialog.present(Some(parent));
}

fn ask_password<F>(parent: &adw::ApplicationWindow, heading: &str, body: &str, on_ok: F)
where
    F: Fn(String) + 'static,
{
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    let entry = gtk4::PasswordEntry::new();
    entry.set_activates_default(true);
    entry.set_margin_top(12);
    entry.set_margin_bottom(12);
    entry.set_margin_start(12);
    entry.set_margin_end(12);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let on_ok = Rc::new(on_ok);
    let d = dialog.clone();
    let e = entry.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        let pw = e.text().to_string();
        on_ok.as_ref()(pw);
        d.close();
    });
    dialog.present(Some(parent));
}

fn ask_text<F>(
    parent: &adw::ApplicationWindow,
    heading: &str,
    body: &str,
    placeholder: &str,
    on_ok: F,
) where
    F: Fn(String) + 'static,
{
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    let entry = gtk4::Entry::new();
    entry.set_activates_default(true);
    entry.set_placeholder_text(Some(placeholder));
    entry.set_margin_top(12);
    entry.set_margin_bottom(12);
    entry.set_margin_start(12);
    entry.set_margin_end(12);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("ok", crate::i18n::tr("Create"));
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let on_ok = Rc::new(on_ok);
    let d = dialog.clone();
    let e = entry.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        let text = e.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        on_ok.as_ref()(text);
        d.close();
    });
    dialog.present(Some(parent));
}

/// True when closing the window can send the app to the background and the
/// user still has a way to bring it back: explicit background mode, a tray
/// icon, or the GNOME Shell status-area extension.
fn background_available(cfg: &crate::core::config::Config) -> bool {
    cfg.keep_in_background
        || cfg.show_tray_icon
        || crate::core::desktop::uses_gnome_status_area()
}

/// Hide the window after a successful unlock when the option is enabled.
///
/// This only makes sense when the user can bring it back (background mode or a
/// tray icon); otherwise the app would become unreachable after hiding.
fn hide_after_unlock(window: &adw::ApplicationWindow) {
    let cfg = crate::core::config::load();
    if cfg.minimize_after_unlock && background_available(&cfg) {
        window.set_visible(false);
    }
}

/// Clipboard auto-clear delay, or 0 when the user disabled clearing.
fn clip_timeout(cfg: &crate::core::config::Config) -> u64 {
    if cfg.clear_clipboard {
        cfg.clipboard_timeout
    } else {
        0
    }
}

fn expand_sequence(sequence: &str, entry: &db::EntryInfo) -> String {
    let totp = db::totp_for_uuid(&entry.uuid).unwrap_or_default();
    sequence
        .replace("{USERNAME}", &entry.username)
        .replace("{PASSWORD}", &entry.password)
        .replace("{TITLE}", &entry.title)
        .replace("{URL}", &entry.url)
        .replace("{TOTP}", &totp)
        .replace("{TAB}", "\t")
        .replace("{ENTER}", "\n")
        .replace("{SPACE}", " ")
}

/// Builds the icon the user explicitly picked for an entry: a stored favicon or
/// a symbolic icon. The built-in KeePassXC icon set is *not* shown here — every
/// entry already carries the fixed `dialog-password-symbolic` identity icon, and
/// only an explicit user choice is worth repeating next to it.
fn entry_user_icon_image(entry: &db::EntryInfo) -> Option<gtk4::Widget> {
    if let Some(uuid) = &entry.custom_icon_uuid {
        if let Some(data) = db::custom_icon_data(uuid) {
            return Some(crate::icons::favicon_widget(&data));
        }
    }
    let name = entry.icon_name.as_ref()?;
    let image = gtk4::Image::from_icon_name(name);
    image.set_pixel_size(16);
    Some(image.upcast())
}

/// Replaces the small identification icon shown before the editor title.
fn set_header_icon(host: &gtk4::Box, icon: Option<gtk4::Widget>) {
    while let Some(child) = host.first_child() {
        host.remove(&child);
    }
    if let Some(icon) = icon {
        icon.set_valign(gtk4::Align::Center);
        host.append(&icon);
    }
}

/// Builds the group icon. Groups always use the symbolic folder (or the
/// recycle bin) icon: their icon is no longer configurable.
fn group_icon_image(is_trash: bool) -> gtk4::Widget {
    let image = gtk4::Image::from_icon_name(crate::icons::group_icon(is_trash));
    image.set_pixel_size(16);
    image.upcast()
}

/// Drops the window keyboard focus. Used when the inline group rename ends so
/// the pencil button does not keep a lingering focus ring afterwards.
fn clear_window_focus(widget: &impl IsA<gtk4::Widget>) {
    if let Some(window) = widget
        .ancestor(gtk4::Window::static_type())
        .and_then(|root| root.downcast::<gtk4::Window>().ok())
    {
        gtk4::prelude::GtkWindowExt::set_focus(&window, None::<&gtk4::Widget>);
    }
}

/// Turns a group row's title into an editable field without opening a dialog.
///
/// Enter saves the new name, Escape (or moving focus elsewhere) restores the
/// original label. `on_saved` receives the new group path. Returns the cancel
/// handle so the caller can stop the editor from anywhere (the window, another
/// row) even when the entry no longer has keyboard focus.
fn start_inline_group_rename<F, G>(
    row: &gtk4::ListBoxRow,
    path: &str,
    name: &str,
    toast_overlay: &adw::ToastOverlay,
    on_saved: F,
    on_canceled: G,
) -> Option<Rc<dyn Fn()>>
where
    F: Fn(String) + 'static,
    G: Fn() + 'static,
{
    let Some(content) = row
        .child()
        .and_then(|child| child.downcast::<gtk4::Box>().ok())
    else {
        return None;
    };
    let Some(label) = content
        .last_child()
        .and_then(|child| child.downcast::<gtk4::Label>().ok())
    else {
        return None;
    };

    let entry = gtk4::Entry::new();
    entry.set_text(name);
    entry.set_hexpand(true);
    entry.set_width_chars(1);
    entry.add_css_class("sidebar-group-rename");
    label.set_visible(false);
    content.append(&entry);

    let finished = Rc::new(Cell::new(false));
    let on_saved = Rc::new(on_saved);
    let on_canceled = Rc::new(on_canceled);
    let toast_overlay = toast_overlay.clone();
    let path = path.to_string();
    let original = name.to_string();

    // Idempotent teardown: no matter how many times a cancel/save path runs,
    // the row must end up showing its label again. Leaving the entry attached
    // would keep the window in a half-editing state where clicks are ignored.
    let cleanup: Rc<dyn Fn()> = {
        let label = label.clone();
        let entry = entry.clone();
        let content = content.clone();
        Rc::new(move || {
            // Move focus away from the entry before removing it: otherwise
            // GTK moves the ListBox selection to the next row, which would
            // open that group behind the user's back. Clearing the window
            // focus outright also avoids leaving a focus ring on the pencil.
            clear_window_focus(&entry);
            label.set_visible(true);
            if entry.parent().is_some() {
                content.remove(&entry);
            }
        })
    };

    let cancel: Rc<dyn Fn()> = {
        let finished = finished.clone();
        let cleanup = cleanup.clone();
        let on_canceled = on_canceled.clone();
        Rc::new(move || {
            finished.set(true);
            cleanup();
            on_canceled();
        })
    };

    {
        let finished = finished.clone();
        let path = path.clone();
        let original = original.clone();
        let cancel = cancel.clone();
        let cleanup = cleanup.clone();
        let on_saved = on_saved.clone();
        let toast_overlay = toast_overlay.clone();
        entry.connect_activate(move |entry| {
            if finished.get() {
                return;
            }
            let new_name = entry.text().trim().to_string();
            if new_name.is_empty() {
                toast_overlay.add_toast(adw::Toast::new(
                    crate::i18n::tr("The group name cannot be empty"),
                ));
                return;
            }
            if new_name == original {
                cancel();
                return;
            }
            match db::rename_group(&path, &new_name) {
                Ok(new_path) => {
                    if finished.replace(true) {
                        return;
                    }
                    // Leave the editable row before the list is rebuilt so
                    // the rebuild does not select and open a group by itself.
                    cleanup();
                    on_saved(new_path);
                }
                Err(error) => {
                    toast_overlay.add_toast(adw::Toast::new(&error));
                }
            }
        });
    }

    {
        let cancel = cancel.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk4::gdk::Key::Escape {
                cancel();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        entry.add_controller(keys);
    }
    {
        let cancel = cancel.clone();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| cancel());
        entry.add_controller(focus);
    }

    let focus_entry = entry.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
        focus_entry.grab_focus();
        focus_entry.select_region(0, -1);
    });

    Some(cancel)
}

/// Check box shown while the multiple-selection mode is active. Clicking the
/// row itself also selects it; this keeps the tick in sync.
fn selection_check(
    list: &gtk4::ListBox,
    row: &gtk4::ListBoxRow,
    visible: bool,
) -> gtk4::CheckButton {
    let check = gtk4::CheckButton::new();
    check.set_valign(gtk4::Align::Center);
    check.set_focus_on_click(false);
    check.set_visible(visible);
    check.add_css_class("selection-check");
    let row = row.downgrade();
    let list = list.downgrade();
    check.connect_toggled(move |check| {
        let (Some(row), Some(list)) = (row.upgrade(), list.upgrade()) else {
            return;
        };
        if check.is_active() {
            if !row.is_selected() {
                list.select_row(Some(&row));
            }
        } else if row.is_selected() {
            list.unselect_row(&row);
        }
    });
    check
}

/// Builds the sidebar row used for entries, both in the entries list of a
/// group and for the ungrouped entries listed under the groups.
fn entry_row(
    entry: &db::EntryInfo,
    list: &gtk4::ListBox,
    selection_mode: &Rc<Cell<bool>>,
) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.set_activatable(true);
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    content.add_css_class("sidebar-entry");
    content.set_margin_top(4);
    content.set_margin_bottom(4);
    content.set_margin_start(2);
    content.set_margin_end(2);

    let check = selection_check(list, &row, selection_mode.get());
    content.append(&check);

    // Every entry is identified by the same password icon. The icon the user
    // chose (a symbolic icon or a downloaded favicon) is kept as an extra
    // marker right next to it.
    let identity = gtk4::Image::from_icon_name("dialog-password-symbolic");
    identity.set_pixel_size(16);
    identity.set_valign(gtk4::Align::Center);
    content.append(&identity);
    if let Some(user_icon) = entry_user_icon_image(entry) {
        user_icon.set_valign(gtk4::Align::Center);
        content.append(&user_icon);
    }

    let text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    text.set_hexpand(true);
    text.set_valign(gtk4::Align::Center);
    let title = gtk4::Label::new(Some(&entry.title));
    title.set_xalign(0.0);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title.add_css_class("sidebar-entry-title");
    text.append(&title);
    if !entry.username.is_empty() && !crate::core::config::load().hide_usernames {
        let username = gtk4::Label::new(Some(&entry.username));
        username.set_xalign(0.0);
        username.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        username.add_css_class("sidebar-entry-username");
        text.append(&username);
    }
    content.append(&text);

    row.set_child(Some(&content));
    row
}

/// Reflects the list selection in the entry check boxes. Group rows start with
/// an icon instead of a check button, so the downcast simply skips them.
fn for_each_row_check(list: &gtk4::ListBox, mut f: impl FnMut(&gtk4::ListBoxRow, &gtk4::CheckButton)) {
    let mut child = list.first_child();
    while let Some(widget) = child {
        if let Some(row) = widget.downcast_ref::<gtk4::ListBoxRow>() {
            if let Some(check) = row
                .child()
                .and_then(|content| content.downcast::<gtk4::Box>().ok())
                .and_then(|content| content.first_child())
                .and_then(|first| first.downcast::<gtk4::CheckButton>().ok())
            {
                f(row, &check);
            }
        }
        child = widget.next_sibling();
    }
}

fn sync_row_checks(list: &gtk4::ListBox) {
    for_each_row_check(list, |row, check| {
        if check.is_active() != row.is_selected() {
            check.set_active(row.is_selected());
        }
    });
}

fn set_row_checks_visible(list: &gtk4::ListBox, visible: bool) {
    for_each_row_check(list, |_, check| check.set_visible(visible));
}

/// A row for the add-entry/add-group popover. It reuses the sandwich menu's
/// styling so both menus look identical.
fn menu_action_row(icon: &str, label: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    button.add_css_class("menu-row");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_margin_top(6);
    row.set_margin_bottom(6);
    row.set_margin_start(8);
    row.set_margin_end(8);
    let image = gtk4::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    row.append(&image);
    let text = gtk4::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    row.append(&text);
    button.set_child(Some(&row));
    button
}

// ---------------------------------------------------------------------------
// Main window
// ---------------------------------------------------------------------------

/// Builds the main window: header bar, view stack, group tree, entry list
/// and actions.
pub fn build_window(app: &adw::Application) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("KeepassGTK")
        .default_width(1200)
        .default_height(760)
        .build();

    // Set while the application is really quitting. The close handler uses it
    // to distinguish a normal quit from "close the window, stay in background".
    let quitting = Rc::new(Cell::new(false));

    let quit_app: Rc<dyn Fn()> = {
        let quitting = quitting.clone();
        let window = window.clone();
        Rc::new(move || {
            quitting.set(true);
            if let Some(app) = window.application() {
                app.quit();
            }
        })
    };

    let header = adw::HeaderBar::new();
    header.set_centering_policy(adw::CenteringPolicy::Strict);

    // Forget a last database whose file vanished before choosing the initial
    // view, so the window opens on the welcome page (open or create a database)
    // instead of asking to unlock a missing file.
    crate::core::config::check_startup_database();
    // Database path selected on the unlock screen (may differ from the last
    // opened database when the user picks a recent vault).
    let startup_cfg = crate::core::config::load();
    let pending_path: Rc<RefCell<String>> =
        Rc::new(RefCell::new(startup_cfg.last_database.clone()));
    // True while the unlock page is being used to set the master password of
    // a brand-new database instead of unlocking an existing one.
    let pending_create: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    // Filled once the unlock page widgets exist; the indirection lets the
    // recent-vault list reset the page before those widgets are built.
    let unlock_mode_impl: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> =
        Rc::new(RefCell::new(None));
    let set_unlock_mode: Rc<dyn Fn(bool)> = {
        let unlock_mode_impl = unlock_mode_impl.clone();
        Rc::new(move |create: bool| {
            if let Some(apply) = unlock_mode_impl.borrow().as_ref() {
                apply(create);
            }
        })
    };
    let key_file: Rc<RefCell<Option<std::path::PathBuf>>> = Rc::new(RefCell::new(None));

    let title_label = gtk4::Label::new(Some(&database_name(&startup_cfg.last_database)));
    title_label.add_css_class("db-title");
    title_label.set_xalign(0.5);
    title_label.set_halign(gtk4::Align::Center);
    // The title is centered in the header bar; letting it shrink with an
    // ellipsis keeps the window buttons visible when the window gets narrow.
    title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_label.set_max_width_chars(28);
    header.set_title_widget(Some(&title_label));

    // State
    let selected_group: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let selected_entry: Rc<RefCell<Option<db::EntryInfo>>> = Rc::new(RefCell::new(None));
    // True after the group edit button is pressed: the next group clicked in
    // the sidebar is renamed in place instead of being opened.
    let rename_mode: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    // True while a row title is already an inline entry. Guards the group
    // selection handler against re-entering the rename flow when the editor
    // takes or loses focus.
    let renaming_now: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    // Cancel handle for the inline editor currently attached to a group row.
    // Kept outside the widget tree so the window can always tear it down,
    // even after keyboard focus has moved to another row.
    let active_rename: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let active_rename_row: Rc<RefCell<Option<gtk4::ListBoxRow>>> =
        Rc::new(RefCell::new(None));

    {
        // Escape cancels the inline group rename no matter which widget owns
        // the keyboard focus. Without this, clicking another row during the
        // edit left the field attached and the UI apparently frozen.
        let active_rename = active_rename.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk4::gdk::Key::Escape {
                let cancel = active_rename.borrow_mut().take();
                if let Some(cancel) = cancel {
                    cancel();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }
    let entries_cache: Rc<RefCell<Vec<db::EntryInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let pending_select: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let last_activity: Rc<RefCell<std::time::Instant>> =
        Rc::new(RefCell::new(std::time::Instant::now()));
    // Multi-selection of entries and groups in the sidebar. Cut/copy keep the
    // selected UUIDs/paths in an in-app clipboard; paste is offered by the
    // add menu.
    let selection_mode: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let entry_clipboard: Rc<RefCell<Option<SelectionClipboard>>> =
        Rc::new(RefCell::new(None));
    // Filled once the refresh closures exist; group rows use it to open the
    // group editor from their context menu.
    let edit_group_action: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> =
        Rc::new(RefCell::new(None));
    // Sidebar ordering toggled by the Groups menu (A-Z when false).
    let sort_descending: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    // Buttons (symbolic icons + tooltips)
    let new_btn = gtk4::Button::from_icon_name("document-new-symbolic");
    new_btn.set_tooltip_text(Some(crate::i18n::tr("New Database")));
    let open_btn = gtk4::Button::from_icon_name("document-open-symbolic");
    open_btn.set_tooltip_text(Some(crate::i18n::tr("Open Database")));
    let locked_open_btn = gtk4::Button::from_icon_name("folder-open-symbolic");
    locked_open_btn.add_css_class("open-button");
    locked_open_btn.set_tooltip_text(Some(crate::i18n::tr("Open Database")));
    locked_open_btn.set_hexpand(true);
    let locked_chevron = gtk4::MenuButton::new();
    locked_chevron.set_icon_name("pan-down-symbolic");
    locked_chevron.add_css_class("open-chevron");
    locked_chevron.set_tooltip_text(Some(crate::i18n::tr("Recent vaults")));
    let locked_new_btn = gtk4::Button::from_icon_name("file-new-symbolic");
    locked_new_btn.set_tooltip_text(Some(crate::i18n::tr("New Database")));
    let locked_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    locked_group.add_css_class("open-pill");
    locked_group.set_margin_start(8);
    locked_group.append(&locked_open_btn);
    locked_group.append(&locked_chevron);

    // Recent vaults popover, opened by the split button chevron.
    let recent_popover = gtk4::Popover::new();
    recent_popover.add_css_class("recent-popover");
    recent_popover.set_has_arrow(true);
    recent_popover.set_position(gtk4::PositionType::Bottom);
    recent_popover.set_offset(0, 6);

    let recent_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    recent_box.set_margin_top(6);
    recent_box.set_margin_bottom(6);
    recent_box.set_margin_start(6);
    recent_box.set_margin_end(6);
    recent_box.set_size_request(165, -1);
    let recent_header = gtk4::Label::new(Some(crate::i18n::tr("Recent vaults")));
    recent_header.set_xalign(0.5);
    recent_header.set_halign(gtk4::Align::Fill);
    recent_header.add_css_class("recent-header");
    let recent_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let recent_empty = gtk4::Label::new(Some(crate::i18n::tr("No recent vaults")));
    recent_empty.set_xalign(0.0);
    recent_empty.add_css_class("recent-empty");
    recent_empty.set_visible(false);
    let recent_clear_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    recent_clear_sep.set_visible(false);
    let recent_clear = gtk4::Button::new();
    recent_clear.add_css_class("flat");
    recent_clear.add_css_class("recent-clear-button");
    recent_clear.set_visible(false);
    let recent_clear_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    recent_clear_row.set_margin_top(3);
    recent_clear_row.set_margin_bottom(3);
    let clear_icon = gtk4::Image::from_icon_name("edit-clear-all-symbolic");
    clear_icon.set_pixel_size(16);
    recent_clear_row.append(&clear_icon);
    let clear_label = gtk4::Label::new(Some(crate::i18n::tr("Clear recents list")));
    clear_label.set_xalign(0.0);
    recent_clear_row.append(&clear_label);
    recent_clear.set_child(Some(&recent_clear_row));
    recent_box.append(&recent_header);
    recent_box.append(&recent_list);
    recent_box.append(&recent_empty);
    recent_box.append(&recent_clear_sep);
    recent_box.append(&recent_clear);
    recent_popover.set_child(Some(&recent_box));
    locked_chevron.set_popover(Some(&recent_popover));

    let refresh_recents: Rc<dyn Fn()> = {
        let recent_list = recent_list.clone();
        let recent_empty = recent_empty.clone();
        let recent_clear = recent_clear.clone();
        let recent_clear_sep = recent_clear_sep.clone();
        let recent_popover = recent_popover.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        Rc::new(move || {
            while let Some(child) = recent_list.first_child() {
                recent_list.remove(&child);
            }
            let cfg = crate::core::config::load();
            let mut items = cfg.recent_databases.clone();
            if !cfg.remember_last_databases {
                items = if cfg.last_database.is_empty() {
                    Vec::new()
                } else {
                    vec![cfg.last_database.clone()]
                };
            } else if items.is_empty() && !cfg.last_database.is_empty() {
                items.push(cfg.last_database.clone());
            }
            let hidden = cfg.hidden_recent_databases.clone();
            items.retain(|path| !path.is_empty() && !hidden.contains(path));
            let limit = cfg.recent_databases_count.max(1) as usize;
            items.truncate(limit);
            for path in items {
                let btn = gtk4::Button::new();
                btn.add_css_class("flat");
                btn.add_css_class("recent-item-button");
                btn.set_hexpand(true);
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                row.add_css_class("recent-item");
                row.set_hexpand(true);
                let label = gtk4::Label::new(Some(&database_name(&path)));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                row.append(&label);
                btn.set_child(Some(&row));
                let pending_path = pending_path.clone();
                let pending_create = pending_create.clone();
                let title_label = title_label.clone();
                let set_unlock_mode = set_unlock_mode.clone();
                let recent_popover = recent_popover.clone();
                btn.connect_clicked(move |_| {
                    *pending_path.borrow_mut() = path.clone();
                    pending_create.set(false);
                    set_unlock_mode(false);
                    title_label.set_text(&database_name(&path));
                    recent_popover.popdown();
                });
                recent_list.append(&btn);
            }
            let has_items = recent_list.first_child().is_some();
            recent_empty.set_visible(!has_items);
            recent_clear.set_visible(has_items);
            recent_clear_sep.set_visible(has_items);
        })
    };
    refresh_recents();
    {
        let refresh_recents = refresh_recents.clone();
        recent_clear.connect_clicked(move |_| {
            let mut cfg = crate::core::config::load();
            cfg.recent_databases.clear();
            // The lock screen still needs last_database to unlock the current
            // vault, so hide it from the fallback too instead of forgetting it.
            if !cfg.last_database.is_empty()
                && !cfg.hidden_recent_databases.contains(&cfg.last_database)
            {
                cfg.hidden_recent_databases.push(cfg.last_database.clone());
            }
            let _ = crate::core::config::save(&cfg);
            refresh_recents();
        });
    }
    let save_btn = gtk4::Button::from_icon_name("document-save-symbolic");
    save_btn.set_tooltip_text(Some(crate::i18n::tr("Save")));
    let lock_btn = gtk4::Button::from_icon_name("system-lock-screen-symbolic");
    lock_btn.set_tooltip_text(Some(crate::i18n::tr("Lock")));
    let add_entry_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    add_entry_btn.set_tooltip_text(Some(crate::i18n::tr("Add New Entry")));
    let edit_entry_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit_entry_btn.set_tooltip_text(Some(crate::i18n::tr("View or Edit Entry")));
    let delete_btn = gtk4::Button::from_icon_name("edit-delete-symbolic");
    delete_btn.set_tooltip_text(Some(crate::i18n::tr("Delete Entry")));
    let copy_user_btn = gtk4::Button::from_icon_name("avatar-default-symbolic");
    copy_user_btn.set_tooltip_text(Some(crate::i18n::tr("Copy Username to Clipboard")));
    let copy_pass_btn = gtk4::Button::from_icon_name("dialog-password-symbolic");
    copy_pass_btn.set_tooltip_text(Some(crate::i18n::tr("Copy Password to Clipboard")));
    let copy_url_btn = gtk4::Button::from_icon_name("web-browser-symbolic");
    copy_url_btn.set_tooltip_text(Some(crate::i18n::tr("Copy URL to Clipboard")));
    let url_chevron = gtk4::MenuButton::new();
    url_chevron.set_icon_name("pan-down-symbolic");
    url_chevron.add_css_class("split-chevron");
    url_chevron.set_tooltip_text(Some(crate::i18n::tr("URL options")));
    let url_menu = gio::Menu::new();
    url_menu.append_item(&gio::MenuItem::new(
        Some(crate::i18n::tr("Open URL in browser")),
        Some("win.open_url"),
    ));
    url_chevron.set_menu_model(Some(&url_menu));
    let copy_url_split = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    copy_url_split.add_css_class("url-split");
    copy_url_split.append(&copy_url_btn);
    copy_url_split.append(&url_chevron);
    let autotype_btn = gtk4::Button::from_icon_name("input-keyboard-symbolic");
    autotype_btn.set_tooltip_text(Some(crate::i18n::tr("Run Auto-Type")));
    let settings_btn = gtk4::Button::from_icon_name("keepassgtk-database-symbolic");
    settings_btn.set_tooltip_text(Some(crate::i18n::tr("Database Settings")));
    let stats_btn = gtk4::Button::from_icon_name("keepassgtk-statistics-symbolic");
    stats_btn.set_tooltip_text(Some(crate::i18n::tr("Statistics")));
    let gen_btn = gtk4::Button::from_icon_name("keepassgtk-dice3-symbolic");
    gen_btn.set_tooltip_text(Some(crate::i18n::tr("Password Generator")));
    let pref_btn = gtk4::Button::from_icon_name("preferences-system-symbolic");
    pref_btn.set_tooltip_text(Some(crate::i18n::tr("Settings")));

    // Hidden buttons used by menu entries
    let import_csv_btn = gtk4::Button::new();
    let import_bw_btn = gtk4::Button::new();
    let import_kp1_btn = gtk4::Button::new();
    let import_1p_btn = gtk4::Button::new();
    let import_opv_btn = gtk4::Button::new();
    let export_csv_btn = gtk4::Button::new();
    let export_html_btn = gtk4::Button::new();
    let share_group_btn = gtk4::Button::new();
    let attachments_btn = gtk4::Button::new();
    let open_url_btn = gtk4::Button::new();
    let add_group_btn = gtk4::Button::new();
    let paste_btn = gtk4::Button::new();

    // Inline search in the sidebar header bar, modeled on Bazaar's search
    // box: a rounded pill holding the entry and a filter menu at the end. The
    // search action itself stays icon-only, as before.
    let search_filters: Rc<RefCell<SearchFilters>> =
        Rc::new(RefCell::new(SearchFilters::default()));
    // Filled once refresh_entries exists; the filter toggles call it.
    let refresh_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let search_entry = gtk4::SearchEntry::new();
    search_entry.set_placeholder_text(Some(crate::i18n::tr("Search entries")));
    search_entry.add_css_class("inline-search");
    search_entry.set_hexpand(true);

    let filter_popover = gtk4::Popover::new();
    filter_popover.set_has_arrow(true);
    let filter_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    filter_box.set_margin_top(12);
    filter_box.set_margin_bottom(12);
    filter_box.set_margin_start(12);
    filter_box.set_margin_end(12);
    let filter_title = gtk4::Label::new(Some(crate::i18n::tr("Filters")));
    filter_title.set_xalign(0.0);
    filter_title.add_css_class("heading");
    filter_box.append(&filter_title);
    let filter_wrap = adw::WrapBox::new();
    filter_wrap.set_child_spacing(6);
    filter_wrap.set_line_spacing(6);
    filter_wrap.set_natural_line_length(260);
    filter_box.append(&filter_wrap);

    let make_filter = |label: &str, apply: fn(&mut SearchFilters, bool)| {
        let button = gtk4::ToggleButton::with_label(label);
        button.add_css_class("pill");
        button.add_css_class("search-filter");
        let filters = search_filters.clone();
        let refresh_slot = refresh_slot.clone();
        button.connect_toggled(move |button| {
            apply(&mut filters.borrow_mut(), button.is_active());
            if let Some(refresh) = refresh_slot.borrow().as_ref() {
                refresh();
            }
        });
        button
    };
    filter_wrap.append(&make_filter(crate::i18n::tr("Expired"), |filters, value| {
        filters.expired = value
    }));
    filter_wrap.append(&make_filter(crate::i18n::tr("Weak password"), |filters, value| {
        filters.weak = value
    }));
    filter_wrap.append(&make_filter(crate::i18n::tr("Passkey"), |filters, value| {
        filters.passkey = value
    }));
    filter_wrap.append(&make_filter(crate::i18n::tr("Favorite"), |filters, value| {
        filters.favorite = value
    }));
    filter_wrap.append(&make_filter(crate::i18n::tr("Attachment"), |filters, value| {
        filters.attachment = value
    }));

    let clear_filters = gtk4::Button::with_label(crate::i18n::tr("Clear filters"));
    clear_filters.add_css_class("flat");
    clear_filters.set_halign(gtk4::Align::Start);
    {
        let filter_wrap = filter_wrap.clone();
        let search_filters = search_filters.clone();
        let refresh_slot = refresh_slot.clone();
        clear_filters.connect_clicked(move |_| {
            *search_filters.borrow_mut() = SearchFilters::default();
            let mut child = filter_wrap.first_child();
            while let Some(widget) = child {
                if let Some(button) = widget.downcast_ref::<gtk4::ToggleButton>() {
                    button.set_active(false);
                }
                child = widget.next_sibling();
            }
            if let Some(refresh) = refresh_slot.borrow().as_ref() {
                refresh();
            }
        });
    }
    filter_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    filter_box.append(&clear_filters);
    filter_popover.set_child(Some(&filter_box));

    let filter_button = gtk4::MenuButton::new();
    filter_button.set_icon_name("keepassgtk-view-filter-symbolic");
    filter_button.add_css_class("flat");
    filter_button.add_css_class("searchbar-button");
    filter_button.set_tooltip_text(Some(crate::i18n::tr("Search filters")));
    filter_button.set_popover(Some(&filter_popover));

    let search_field = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    search_field.add_css_class("search-box");
    search_field.append(&search_entry);
    search_field.append(&filter_button);

    let search_button = gtk4::Button::from_icon_name("system-search-symbolic");
    search_button.set_tooltip_text(Some(crate::i18n::tr("Search")));
    // The icon stays in the header bar; the field itself is a second top bar
    // directly below it and only appears while searching.
    search_field.set_margin_top(6);
    search_field.set_margin_bottom(6);
    search_field.set_margin_start(8);
    search_field.set_margin_end(8);
    search_field.set_visible(false);

    let menu_button = gtk4::MenuButton::new();
    menu_button.set_icon_name("open-menu-symbolic");
    menu_button.set_tooltip_text(Some(crate::i18n::tr("Main menu")));

    // Add menu: new entry, new group and (when something was cut or copied)
    // pasting the in-app entry clipboard.
    let add_menu_button = gtk4::MenuButton::new();
    add_menu_button.set_icon_name("list-add-symbolic");
    add_menu_button.set_tooltip_text(Some(crate::i18n::tr("Add entry or group")));
    let add_popover = gtk4::Popover::new();
    add_popover.set_has_arrow(true);
    add_popover.set_position(gtk4::PositionType::Bottom);
    add_popover.set_offset(0, 6);
    add_popover.add_css_class("app-menu");
    let add_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    add_box.set_margin_top(6);
    add_box.set_margin_bottom(6);
    add_box.set_margin_start(6);
    add_box.set_margin_end(6);
    add_box.set_size_request(190, -1);

    let add_entry_row = menu_action_row("document-new-symbolic", crate::i18n::tr("New entry"));
    {
        let source = add_entry_btn.clone();
        let popover = add_popover.clone();
        add_entry_row.connect_clicked(move |_| {
            popover.popdown();
            source.emit_clicked();
        });
    }
    let add_group_row = menu_action_row("folder-new-symbolic", crate::i18n::tr("New group"));
    {
        let source = add_group_btn.clone();
        let popover = add_popover.clone();
        add_group_row.connect_clicked(move |_| {
            popover.popdown();
            source.emit_clicked();
        });
    }
    let add_paste_row = menu_action_row("edit-paste-symbolic", crate::i18n::tr("Paste items"));
    add_paste_row.set_sensitive(false);
    {
        let source = paste_btn.clone();
        let popover = add_popover.clone();
        add_paste_row.connect_clicked(move |_| {
            popover.popdown();
            source.emit_clicked();
        });
    }
    add_box.append(&add_entry_row);
    add_box.append(&add_group_row);
    add_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    add_box.append(&add_paste_row);
    add_popover.set_child(Some(&add_box));
    add_menu_button.set_popover(Some(&add_popover));

    let select_button = gtk4::ToggleButton::new();
    select_button.set_icon_name("selection-mode-symbolic");
    select_button.set_tooltip_text(Some(crate::i18n::tr("Select entries and groups")));
    let edit_group_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit_group_btn.set_tooltip_text(Some(crate::i18n::tr("Rename group")));
    // The pencil only makes sense on the groups page; the visibility handler
    // below keeps it in sync with the sidebar stack.
    edit_group_btn.set_visible(true);

    let locked_box = Rc::new(gtk4::Box::new(gtk4::Orientation::Horizontal, 6));
    locked_box.append(&locked_group);
    locked_box.append(&locked_new_btn);
    header.pack_start(locked_box.as_ref());

    // The sandwich menu is built once every closure it needs exists; see the
    // end of this function.

    // Groups list (sidebar, groups page). Secrets navigates groups with a
    // list of rows made of a circular icon and a title, so use a ListBox with
    // the same custom row widgets instead of a TreeView.
    let group_list = gtk4::ListBox::new();
    group_list.set_selection_mode(gtk4::SelectionMode::Single);
    group_list.add_css_class("sidebar-groups");
    group_list.add_css_class("navigation-sidebar");
    let group_paths: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    // Entries stored directly in the database root belong to no group; the
    // groups page lists them below the groups. `root_entry_uuids` maps their
    // row index (offset by the number of group rows) to the entry UUID.
    let root_entry_uuids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let groups_scroll = gtk4::ScrolledWindow::builder()
        .child(&group_list)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .overlay_scrolling(false)
        .build();
    groups_scroll.add_css_class("sidebar-groups-scroll");

    // Entries list (sidebar, entries page)
    let entries_list = gtk4::ListBox::new();
    entries_list.set_selection_mode(gtk4::SelectionMode::Single);
    entries_list.add_css_class("sidebar-entries");
    entries_list.add_css_class("navigation-sidebar");
    let entries_scroll = gtk4::ScrolledWindow::builder()
        .child(&entries_list)
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .overlay_scrolling(false)
        .build();

    let entries_page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    entries_page_box.append(&entries_scroll);

    let sidebar_stack = gtk4::Stack::new();
    sidebar_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    sidebar_stack.add_named(&groups_scroll, Some("groups"));
    sidebar_stack.add_named(&entries_page_box, Some("entries"));
    sidebar_stack.set_visible_child_name("groups");
    {
        // The pencil is only shown when no group is open. Leaving the groups
        // page also disarms the rename mode and tears down an inline editor
        // that might still be attached to a row.
        let edit_group_btn = edit_group_btn.clone();
        let rename_mode = rename_mode.clone();
        let renaming_now = renaming_now.clone();
        let active_rename = active_rename.clone();
        let active_rename_row = active_rename_row.clone();
        sidebar_stack.connect_visible_child_name_notify(move |stack| {
            let on_groups = stack.visible_child_name().as_deref() == Some("groups");
            edit_group_btn.set_visible(on_groups);
            if !on_groups {
                rename_mode.set(false);
                let cancel = active_rename.borrow_mut().take();
                if let Some(cancel) = cancel {
                    cancel();
                }
                renaming_now.set(false);
                *active_rename_row.borrow_mut() = None;
            }
        });
    }

    let sidebar_header = adw::HeaderBar::new();
    sidebar_header.set_centering_policy(adw::CenteringPolicy::Loose);
    // The sidebar header only carries actions; in the collapsed layout this
    // header bar sits at the window edge and libadwaita adds the window
    // buttons to it. Without a title the header stays as narrow as its
    // buttons, so the window can really shrink to its minimum width.
    sidebar_header.set_show_title(false);
    let back_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
    back_btn.set_tooltip_text(Some(crate::i18n::tr("Return to groups")));
    back_btn.set_visible(false);
    sidebar_header.pack_start(&back_btn);
    sidebar_header.pack_start(&add_menu_button);
    sidebar_header.pack_start(&select_button);
    sidebar_header.pack_start(&edit_group_btn);
    // pack_end packs from the right edge, so the first widget stays rightmost.
    // Pack the menu first to leave the search button to its left.
    sidebar_header.pack_end(&menu_button);
    sidebar_header.pack_end(&search_button);

    // Selection action bar, only visible while entries are selected.
    let selection_count = gtk4::Label::new(Some(crate::i18n::tr("None selected")));
    selection_count.set_xalign(0.0);
    selection_count.set_hexpand(true);
    selection_count.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    selection_count.add_css_class("selection-count");
    let clear_selection_btn = gtk4::Button::from_icon_name("edit-clear-all-symbolic");
    clear_selection_btn.set_tooltip_text(Some(crate::i18n::tr("Clear selection")));
    let cut_selection_btn = gtk4::Button::from_icon_name("edit-cut-symbolic");
    cut_selection_btn.set_tooltip_text(Some(crate::i18n::tr("Cut entries and groups")));
    let copy_selection_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
    copy_selection_btn.set_tooltip_text(Some(crate::i18n::tr("Copy entries and groups")));
    let delete_selection_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
    delete_selection_btn.set_tooltip_text(Some(crate::i18n::tr("Delete entries and groups (move to trash)")));
    let selection_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    selection_bar.add_css_class("selection-bar");
    selection_bar.append(&selection_count);
    selection_bar.append(&clear_selection_btn);
    selection_bar.append(&cut_selection_btn);
    selection_bar.append(&copy_selection_btn);
    selection_bar.append(&delete_selection_btn);
    selection_bar.set_visible(false);

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    // Added after the header bar, so it slides in right below it.
    sidebar_toolbar.add_top_bar(&search_field);
    sidebar_toolbar.add_bottom_bar(&selection_bar);
    sidebar_toolbar.set_content(Some(&sidebar_stack));

    // Content page: the entry editor embedded in the split view.
    let content_title = adw::WindowTitle::new("", "");
    // Small icon shown before the name: the icon the user picked for the open
    // entry, mirroring the extra marker in the sidebar.
    let content_icon_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    content_icon_host.set_valign(gtk4::Align::Start);
    content_icon_host.set_margin_top(1);
    let content_title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    content_title_box.set_halign(gtk4::Align::Center);
    content_title_box.set_valign(gtk4::Align::Center);
    content_title_box.append(&content_icon_host);
    content_title_box.append(&content_title);
    let content_header = adw::HeaderBar::new();
    content_header.set_centering_policy(adw::CenteringPolicy::Strict);
    content_header.set_title_widget(Some(&content_title_box));
    // Apply/Cancel/OK of the entry editor live here, to the right of the
    // title, and are only visible while the editor has unsaved changes.
    let content_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    content_header.pack_end(&content_actions);
    let editor_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    editor_host.set_vexpand(true);

    // Placeholder shown whenever no entry is selected, as in Secrets. The
    // title changes with the sidebar page: the groups list (which also lists
    // the ungrouped entries) asks for an entry or a group, the entries list
    // for an entry.
    let empty_state = adw::StatusPage::new();
    empty_state.set_icon_name(Some("io.github.keepassgtk.KeepassGTK-symbolic"));
    empty_state.set_title(crate::i18n::tr("Select an entry or group"));
    empty_state.set_vexpand(true);
    editor_host.append(&empty_state);

    // Replaces the editor (or the previous placeholder) with the shared
    // StatusPage and the title matching the sidebar page.
    let show_empty_state: Rc<dyn Fn(&str)> = {
        let editor_host = editor_host.clone();
        let empty_state = empty_state.clone();
        let content_actions = content_actions.clone();
        let content_icon_host = content_icon_host.clone();
        Rc::new(move |title: &str| {
            empty_state.set_title(title);
            set_header_icon(&content_icon_host, None);
            while let Some(child) = editor_host.first_child() {
                editor_host.remove(&child);
            }
            while let Some(child) = content_actions.first_child() {
                content_actions.remove(&child);
            }
            editor_host.append(&empty_state);
        })
    };

    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(&editor_host));

    let split_view = adw::NavigationSplitView::new();
    let sidebar_page = adw::NavigationPage::new(&sidebar_toolbar, crate::i18n::tr("Groups"));
    let content_page = adw::NavigationPage::new(&content_toolbar, crate::i18n::tr("Entry"));
    split_view.set_sidebar(Some(&sidebar_page));
    split_view.set_content(Some(&content_page));
    split_view.set_sidebar_width_fraction(0.28);

    // Adaptive layout, following the pattern GNOME Secrets uses for its
    // unlocked view: the adaptive subtree lives inside an AdwBreakpointBin
    // with an explicit minimum size, and the breakpoints are added to that bin
    // instead of the window. The bin reports a smaller minimum than the split
    // view needs when uncollapsed, so the window can really shrink to 360px.
    let main_bin = adw::BreakpointBin::new();
    main_bin.set_width_request(360);
    main_bin.set_height_request(320);
    main_bin.set_child(Some(&split_view));

    // Once the bin gets narrow the split view collapses into a single pane.
    // The sidebar is shown first; opening an entry pushes the editor as the
    // content page, which receives a back button automatically.
    //
    // AdwBreakpointBin applies only the last matching breakpoint, so a single
    // breakpoint is used: the inline search entry also gives its fixed width
    // back here, otherwise it would keep the collapsed header too wide.
    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 720sp")
            .expect("valid breakpoint condition"),
    );
    breakpoint.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    breakpoint.add_setter(&search_entry, "width-request", Some(&0i32.to_value()));
    main_bin.add_breakpoint(breakpoint);

    // Welcome page, modeled on GNOME Secrets: shown on first start, while no
    // vault has ever been opened. It is the only page without a database.
    let welcome_page = adw::StatusPage::new();
    welcome_page.set_icon_name(Some("io.github.keepassgtk.KeepassGTK"));
    welcome_page.set_title(crate::i18n::tr("KeepassGTK"));
    welcome_page.set_description(Some(crate::i18n::tr("Create or open a KeePass vault to get started.")));
    let welcome_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    welcome_actions.set_halign(gtk4::Align::Center);
    welcome_actions.set_margin_top(12);
    let welcome_new = gtk4::Button::with_label(crate::i18n::tr("New database"));
    welcome_new.add_css_class("pill");
    welcome_new.add_css_class("suggested-action");
    let welcome_open = gtk4::Button::with_label(crate::i18n::tr("Open Database"));
    welcome_open.add_css_class("pill");
    welcome_actions.append(&welcome_new);
    welcome_actions.append(&welcome_open);
    welcome_page.set_child(Some(&welcome_actions));
    {
        let new_btn = new_btn.clone();
        welcome_new.connect_clicked(move |_| new_btn.emit_clicked());
    }
    {
        let open_btn = open_btn.clone();
        welcome_open.connect_clicked(move |_| open_btn.emit_clicked());
    }
    let welcome_header = adw::HeaderBar::new();
    welcome_header.set_centering_policy(adw::CenteringPolicy::Strict);
    let welcome_title = gtk4::Label::new(Some(crate::i18n::tr("KeepassGTK")));
    welcome_title.add_css_class("db-title");
    welcome_header.set_title_widget(Some(&welcome_title));
    let welcome_toolbar = adw::ToolbarView::new();
    welcome_toolbar.add_top_bar(&welcome_header);
    welcome_toolbar.set_content(Some(&welcome_page));

    // UI lock page: the vault stays decrypted in memory so the Secret Service
    // bridge and the browser extension keep working, while the window asks for
    // the PIN/password configured in Preferences.
    let ui_lock_page = adw::StatusPage::new();
    ui_lock_page.set_icon_name(Some("io.github.keepassgtk.KeepassGTK"));
    ui_lock_page.set_title(crate::i18n::tr("KeepassGTK"));
    ui_lock_page.set_description(Some(
        crate::i18n::tr(
            "The interface is locked. The database remains available to \
             applications and the browser extension.",
        ),
    ));
    let ui_lock_column = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    ui_lock_column.set_halign(gtk4::Align::Center);
    ui_lock_column.set_width_request(320);
    let ui_pin_entry = gtk4::PasswordEntry::new();
    ui_pin_entry.set_placeholder_text(Some(crate::i18n::tr("Interface password or PIN")));
    ui_pin_entry.set_show_peek_icon(true);
    ui_pin_entry.set_activates_default(true);
    ui_lock_column.append(&ui_pin_entry);
    let ui_unlock_btn = gtk4::Button::with_label(crate::i18n::tr("Unlock"));
    ui_unlock_btn.add_css_class("suggested-action");
    ui_unlock_btn.add_css_class("pill");
    ui_unlock_btn.set_halign(gtk4::Align::Center);
    ui_lock_column.append(&ui_unlock_btn);
    let ui_full_lock_btn = gtk4::Button::with_label(crate::i18n::tr("Lock the database"));
    ui_full_lock_btn.add_css_class("flat");
    ui_full_lock_btn.set_halign(gtk4::Align::Center);
    ui_lock_column.append(&ui_full_lock_btn);
    ui_lock_page.set_child(Some(&ui_lock_column));
    let ui_lock_header = adw::HeaderBar::new();
    ui_lock_header.set_centering_policy(adw::CenteringPolicy::Strict);
    let ui_lock_title = gtk4::Label::new(Some(crate::i18n::tr("KeepassGTK")));
    ui_lock_title.add_css_class("db-title");
    ui_lock_header.set_title_widget(Some(&ui_lock_title));
    let ui_lock_toolbar = adw::ToolbarView::new();
    ui_lock_toolbar.add_top_bar(&ui_lock_header);
    ui_lock_toolbar.set_content(Some(&ui_lock_page));

    // Unlock page. The column is centered and clamped so it widens with the
    // window up to a comfortable measure and shrinks when space runs out; the
    // scroll view keeps the button reachable on short windows and shows its
    // scrollbar (no overlay) instead of clipping the content.
    let unlock_center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    unlock_center.set_valign(gtk4::Align::Fill);
    unlock_center.set_vexpand(true);

    let unlock_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    unlock_box.set_halign(gtk4::Align::Fill);
    unlock_box.set_valign(gtk4::Align::Center);
    unlock_box.set_vexpand(true);
    unlock_box.set_margin_top(24);
    unlock_box.set_margin_bottom(24);
    unlock_box.set_margin_start(18);
    unlock_box.set_margin_end(18);

    let unlock_icon = gtk4::Image::from_icon_name("io.github.keepassgtk.KeepassGTK");
    unlock_icon.set_pixel_size(104);
    unlock_icon.set_halign(gtk4::Align::Center);
    unlock_icon.set_margin_bottom(42);

    let unlock_title = gtk4::Label::new(Some(crate::i18n::tr("Unlock vault")));
    unlock_title.add_css_class("unlock-heading");
    unlock_title.set_margin_bottom(36);

    let unlock_column = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    unlock_column.set_halign(gtk4::Align::Fill);

    let pwd_field = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    pwd_field.add_css_class("unlock-field");
    pwd_field.set_margin_bottom(24);
    let pwd_entry = gtk4::Entry::new();
    pwd_entry.set_placeholder_text(Some(crate::i18n::tr("Password")));
    pwd_entry.set_visibility(false);
    pwd_entry.set_input_purpose(gtk4::InputPurpose::Password);
    pwd_entry.set_hexpand(true);
    pwd_field.append(&pwd_entry);
    let reveal_btn = gtk4::Button::from_icon_name("view-reveal-symbolic");
    reveal_btn.add_css_class("flat");
    reveal_btn.set_tooltip_text(Some(crate::i18n::tr("Show password")));
    pwd_field.append(&reveal_btn);
    unlock_column.append(&pwd_field);

    let creds_title = gtk4::Label::new(Some(crate::i18n::tr("Additional credentials")));
    creds_title.set_halign(gtk4::Align::Center);
    creds_title.add_css_class("unlock-section");
    creds_title.set_margin_bottom(18);
    unlock_column.append(&creds_title);

    // Plain rows (no card): icon on the left, title over subtitle. The stack is
    // centered and hugged so both rows share the same left edge, like in the
    // reference unlock screen.
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.set_halign(gtk4::Align::Center);
    card.set_margin_bottom(40);

    let key_row = gtk4::Button::new();
    key_row.add_css_class("credential-row");
    let key_row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    key_row_box.set_halign(gtk4::Align::Fill);
    key_row_box.set_hexpand(true);
    let key_icon = gtk4::Image::from_icon_name("dialog-password-symbolic");
    key_icon.set_pixel_size(16);
    key_icon.set_valign(gtk4::Align::Center);
    key_icon.add_css_class("credential-icon");
    let key_text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    key_text.set_hexpand(true);
    let key_title = gtk4::Label::new(Some(crate::i18n::tr("Key file")));
    key_title.set_xalign(0.0);
    key_title.add_css_class("credential-title");
    let key_sub = gtk4::Label::new(Some(crate::i18n::tr("Select key file")));
    key_sub.set_xalign(0.0);
    key_sub.add_css_class("credential-subtitle");
    key_text.append(&key_title);
    key_text.append(&key_sub);
    key_row_box.append(&key_icon);
    key_row_box.append(&key_text);
    key_row.set_child(Some(&key_row_box));
    card.append(&key_row);

    let card_row = gtk4::Button::new();
    card_row.add_css_class("credential-row");
    let card_row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    card_row_box.set_halign(gtk4::Align::Fill);
    card_row_box.set_hexpand(true);
    let sc_icon = gtk4::Image::from_icon_name("auth-smartcard-symbolic");
    sc_icon.set_pixel_size(16);
    sc_icon.set_valign(gtk4::Align::Center);
    sc_icon.add_css_class("credential-icon");
    let card_text = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card_text.set_hexpand(true);
    let card_title = gtk4::Label::new(Some(crate::i18n::tr("Smart card")));
    card_title.set_xalign(0.0);
    card_title.add_css_class("credential-title");
    let card_sub = gtk4::Label::new(Some(crate::i18n::tr("Select certificate")));
    card_sub.set_xalign(0.0);
    card_sub.add_css_class("credential-subtitle");
    card_text.append(&card_title);
    card_text.append(&card_sub);
    card_row_box.append(&sc_icon);
    card_row_box.append(&card_text);
    card_row.set_child(Some(&card_row_box));
    card.append(&card_row);
    unlock_column.append(&card);

    let unlock_btn = gtk4::Button::with_label(crate::i18n::tr("Unlock"));
    unlock_btn.add_css_class("unlock-button");
    unlock_btn.set_halign(gtk4::Align::Center);
    unlock_column.append(&unlock_btn);

    // The same page unlocks an existing vault and sets the master password of
    // a new one. Only the wording and the extra credentials change.
    {
        let unlock_title = unlock_title.clone();
        let unlock_btn = unlock_btn.clone();
        let creds_title = creds_title.clone();
        let card = card.clone();
        *unlock_mode_impl.borrow_mut() = Some(Rc::new(move |create: bool| {
            unlock_title.set_text(if create {
                crate::i18n::tr("Create database")
            } else {
                crate::i18n::tr("Unlock vault")
            });
            unlock_btn.set_label(if create { crate::i18n::tr("Create") } else { crate::i18n::tr("Unlock") });
            creds_title.set_visible(!create);
            card.set_visible(!create);
        }));
    }

    unlock_box.append(&unlock_icon);
    unlock_box.append(&unlock_title);
    unlock_box.append(&unlock_column);
    unlock_center.append(&unlock_box);

    let unlock_clamp = adw::Clamp::builder()
        .maximum_size(420)
        .tightening_threshold(320)
        .child(&unlock_center)
        .build();
    let unlock_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .overlay_scrolling(false)
        .child(&unlock_clamp)
        .build();
    unlock_scroll.set_vexpand(true);

    // Key file chooser
    {
        let window = window.clone();
        let key_file = key_file.clone();
        let key_sub = key_sub.clone();
        key_row.connect_clicked(move |_| {
            let key_file = key_file.clone();
            let key_sub = key_sub.clone();
            open_file(&window, crate::i18n::tr("Select key file"), move |path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(crate::i18n::tr("Key file"))
                    .to_string();
                key_sub.set_text(&name);
                *key_file.borrow_mut() = Some(path);
            });
        });
    }

    // Smartcard row (no PC/SC support yet)
    {
        let window = window.clone();
        card_row.connect_clicked(move |_| {
            show_info(
                &window,
                crate::i18n::tr("Smart card"),
                crate::i18n::tr("No smart cards were detected. Connect a card reader and update to select the certificate."),
            );
        });
    }

    // Reveal / conceal the password
    {
        let pwd_entry = pwd_entry.clone();
        let reveal_btn_cb = reveal_btn.clone();
        reveal_btn.connect_clicked(move |_| {
            let visible = reveal_btn_cb
                .icon_name()
                .map(|name| name == "view-conceal-symbolic")
                .unwrap_or(false);
            pwd_entry.set_visibility(!visible);
            reveal_btn_cb.set_icon_name(if visible {
                "view-reveal-symbolic"
            } else {
                "view-conceal-symbolic"
            });
        });
    }

    let unlock_toolbar = adw::ToolbarView::new();
    unlock_toolbar.add_top_bar(&header);
    unlock_toolbar.set_content(Some(&unlock_scroll));

    let view_stack = adw::ViewStack::new();
    view_stack.add_titled(&welcome_toolbar, Some("welcome"), crate::i18n::tr("Welcome"));
    view_stack.add_titled(&unlock_toolbar, Some("unlock"), crate::i18n::tr("Unlock"));
    view_stack.add_titled(&ui_lock_toolbar, Some("ui_lock"), crate::i18n::tr("Locked"));
    view_stack.add_titled(&main_bin, Some("main"), crate::i18n::tr("Main"));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&view_stack));
    window.set_content(Some(&toast_overlay));

    // Initial view: the welcome page until a vault has been opened once,
    // otherwise the unlock page for the last database. Only an existing last
    // database opens the unlock page; recent entries stay reachable from the
    // welcome flow if they point somewhere else.
    let has_known_database = !startup_cfg.last_database.is_empty();
    view_stack.set_visible_child_name(if has_known_database { "unlock" } else { "welcome" });

    // -----------------------------------------------------------------
    // Refresh closures
    // -----------------------------------------------------------------

    let refresh_groups: Rc<dyn Fn()> = {
        let group_list = group_list.clone();
        let group_paths = group_paths.clone();
        let root_entry_uuids = root_entry_uuids.clone();
        let selection_mode = selection_mode.clone();
        let sort_descending = sort_descending.clone();
        let edit_group_action = edit_group_action.clone();
        Rc::new(move || {
            while let Some(child) = group_list.first_child() {
                group_list.remove(&child);
            }
            group_paths.borrow_mut().clear();
            root_entry_uuids.borrow_mut().clear();
            if !db::is_open() {
                return;
            }
            let mut groups = db::group_infos();
            groups.sort_by_key(|group| group.path.to_lowercase());
            if sort_descending.get() {
                groups.reverse();
            }

            for group in groups {
                let path = group.path.clone();
                let name = group.name.clone();
                let depth = path.matches('/').count() as i32;
                let is_trash = name == "Lixeira" || name == "Recycle Bin";

                let row = gtk4::ListBoxRow::new();
                // Group rows take part in the multiple selection just like
                // entries; the row-selected handler ignores them while the
                // selection mode is active.
                row.set_activatable(true);
                row.set_selectable(true);
                let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
                content.add_css_class("sidebar-group");
                content.set_margin_top(6);
                content.set_margin_bottom(6);
                content.set_margin_start(8 + depth * 18);
                content.set_margin_end(8);

                let check = selection_check(&group_list, &row, selection_mode.get());
                content.append(&check);

                let icon = group_icon_image(is_trash);
                icon.set_valign(gtk4::Align::Center);
                content.append(&icon);

                let label = gtk4::Label::new(Some(&name));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                label.add_css_class("sidebar-group-title");
                content.append(&label);

                row.set_child(Some(&content));
                row.set_tooltip_text(Some(&path));

                // Right-click menu with the group editor.
                let popover = gtk4::Popover::new();
                popover.set_has_arrow(true);
                popover.add_css_class("app-menu");
                let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                let edit_row = menu_action_row("document-edit-symbolic", crate::i18n::tr("Rename group"));
                {
                    let popover = popover.clone();
                    let action = edit_group_action.clone();
                    let path = path.clone();
                    edit_row.connect_clicked(move |_| {
                        popover.popdown();
                        if let Some(action) = action.borrow().as_ref() {
                            action(path.clone());
                        }
                    });
                }
                menu_box.append(&edit_row);
                popover.set_child(Some(&menu_box));
                let right_click = gtk4::GestureClick::new();
                right_click.set_button(3);
                {
                    let popover = popover.clone();
                    right_click.connect_pressed(move |gesture, _, x, y| {
                        gesture.set_state(gtk4::EventSequenceState::Claimed);
                        popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(
                            x as i32,
                            y as i32,
                            1,
                            1,
                        )));
                        popover.popup();
                    });
                }
                row.add_controller(right_click);

                group_list.append(&row);
                popover.set_parent(&row);
                {
                    let popover = popover.clone();
                    row.connect_destroy(move |_| popover.unparent());
                }
                group_paths.borrow_mut().push((path, name));
            }

            // Entries stored directly in the database root have no group, so
            // they are listed below the groups to keep them reachable.
            let mut ungrouped: Vec<db::EntryInfo> = db::all_entries()
                .into_iter()
                .filter(|entry| entry.group.is_empty())
                .collect();
            ungrouped.sort_by_key(|entry| entry.title.to_lowercase());
            if sort_descending.get() {
                ungrouped.reverse();
            }
            for entry in ungrouped {
                let row = entry_row(&entry, &group_list, &selection_mode);
                row.set_tooltip_text(Some(crate::i18n::tr("Entry without group (database root)")));
                group_list.append(&row);
                root_entry_uuids.borrow_mut().push(entry.uuid);
            }
        })
    };

    let clear_entries_ui: Rc<dyn Fn()> = {
        let entries_list = entries_list.clone();
        Rc::new(move || {
            while let Some(child) = entries_list.first_child() {
                entries_list.remove(&child);
            }
            entries_list.unselect_all();
        })
    };

    let refresh_entries: Rc<dyn Fn()> = {
        let entries_list = entries_list.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let entries_cache = entries_cache.clone();
        let search_entry = search_entry.clone();
        let selected_entry = selected_entry.clone();
        let pending_select = pending_select.clone();
        let show_empty_state = show_empty_state.clone();
        let content_title = content_title.clone();
        let content_icon_host = content_icon_host.clone();
        let selection_mode = selection_mode.clone();
        let split_view = split_view.clone();
        let search_filters = search_filters.clone();
        let sort_descending = sort_descending.clone();
        Rc::new(move || {
            let previous = pending_select
                .borrow_mut()
                .take()
                .or_else(|| selected_entry.borrow().as_ref().map(|e| e.uuid.clone()));
            while let Some(child) = entries_list.first_child() {
                entries_list.remove(&child);
            }
            entries_cache.borrow_mut().clear();
            *selected_entry.borrow_mut() = None;
            if !db::is_open() {
                return;
            }
            let all = db::all_entries();
            let filter = search_entry.text().to_lowercase();
            let active_filters = *search_filters.borrow();
            let grp = selected_group.borrow().clone();
            let mut shown = Vec::new();
            for e in all {
                if !grp.is_empty() && grp != "(all)" {
                    let prefix = format!("{}/", grp);
                    if e.group != grp && !e.group.starts_with(&prefix) {
                        continue;
                    }
                }
                if !filter.is_empty()
                    && !e.title.to_lowercase().contains(&filter)
                    && !e.username.to_lowercase().contains(&filter)
                    && !e.url.to_lowercase().contains(&filter)
                {
                    continue;
                }
                if !active_filters.matches(&e) {
                    continue;
                }
                shown.push(e);
            }
            shown.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
            if sort_descending.get() {
                shown.reverse();
            }
            *entries_cache.borrow_mut() = shown.clone();

            let mut chosen: Option<gtk4::ListBoxRow> = None;
            for e in shown {
                let row = entry_row(&e, &entries_list, &selection_mode);
                entries_list.append(&row);
                if previous.as_deref() == Some(e.uuid.as_str()) {
                    chosen = Some(row);
                }
            }
            // On the groups page there is nothing to auto-select: the user has
            // to pick a group or one of the ungrouped entries. An entry that
            // was explicitly selected (or just saved) is kept, so saving an
            // ungrouped entry does not drop the user back to the placeholder.
            let on_entries_page = sidebar_stack.visible_child_name().as_deref() == Some("entries");
            let row = if selection_mode.get() {
                // Selection mode: the user picks rows explicitly, so never
                // auto-select or open anything after a refresh.
                None
            } else if on_entries_page {
                // In the collapsed (phone-like) layout the entries list is a
                // destination of its own: don't auto-open the first entry, so
                // the user sees the list and taps the entry they want.
                chosen.or_else(|| {
                    if split_view.is_collapsed() {
                        None
                    } else {
                        entries_list.row_at_index(0)
                    }
                })
            } else {
                chosen
            };
            if let Some(row) = row {
                entries_list.select_row(Some(&row));
            } else {
                // Nothing to select (empty group, empty search or the groups
                // page): show the placeholder instead of the previous entry.
                show_empty_state(if on_entries_page {
                    crate::i18n::tr("Select an entry")
                } else {
                    crate::i18n::tr("Select an entry or group")
                });
                content_title.set_title("");
                content_title.set_subtitle("");
                set_header_icon(&content_icon_host, None);
            }
        })
    };

    *refresh_slot.borrow_mut() = Some(refresh_entries.clone());

    // Renames a group in place: its sidebar title turns into an editable
    // field, so no extra editor window is needed.
    let start_group_rename: Rc<dyn Fn(String)> = {
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let sidebar_page = sidebar_page.clone();
        let back_btn = back_btn.clone();
        let group_list = group_list.clone();
        let group_paths = group_paths.clone();
        let toast_overlay = toast_overlay.clone();
        let rename_mode = rename_mode.clone();
        let renaming_now = renaming_now.clone();
        let active_rename = active_rename.clone();
        let active_rename_row = active_rename_row.clone();
        Rc::new(move |path: String| {
            if !db::is_open() || renaming_now.get() {
                return;
            }
            // The inline editor lives in the groups list, so make sure that is
            // the visible page before locating the row.
            if sidebar_stack.visible_child_name().as_deref() != Some("groups") {
                sidebar_stack.set_visible_child_name("groups");
                back_btn.set_visible(false);
                sidebar_page.set_title(crate::i18n::tr("Groups"));
            }
            let index = group_paths.borrow().iter().position(|(p, _)| *p == path);
            let Some(index) = index else {
                rename_mode.set(false);
                return;
            };
            let name = group_paths.borrow()[index].1.clone();
            let Some(row) = group_list.row_at_index(index as i32) else {
                rename_mode.set(false);
                return;
            };

            let old_path = path.clone();
            let selected_group = selected_group.clone();
            let refresh_groups = refresh_groups.clone();
            let refresh_entries = refresh_entries.clone();
            let toast_overlay = toast_overlay.clone();
            let save_toast = toast_overlay.clone();
            let rename_mode_saved = rename_mode.clone();
            let rename_mode_canceled = rename_mode.clone();
            let rename_mode_failed = rename_mode.clone();
            let renaming_saved = renaming_now.clone();
            let renaming_canceled = renaming_now.clone();
            let renaming_started = renaming_now.clone();
            let active_saved = active_rename.clone();
            let active_canceled = active_rename.clone();
            let active_started = active_rename.clone();
            let active_row_saved = active_rename_row.clone();
            let active_row_canceled = active_rename_row.clone();
            let active_row_started = active_rename_row.clone();
            let group_list_canceled = group_list.clone();
            // Guard the selection handler before the entry is attached: adding
            // a focusable child may move the ListBox selection around.
            renaming_now.set(true);
            *active_rename_row.borrow_mut() = Some(row.clone());
            let started = start_inline_group_rename(
                &row,
                &path,
                &name,
                &toast_overlay,
                move |new_path| {
                    let current = selected_group.borrow().clone();
                    if current == old_path {
                        *selected_group.borrow_mut() = new_path.clone();
                    } else if let Some(suffix) =
                        current.strip_prefix(&format!("{old_path}/"))
                    {
                        *selected_group.borrow_mut() = format!("{new_path}/{suffix}");
                    }
                    rename_mode_saved.set(false);
                    *active_saved.borrow_mut() = None;
                    *active_row_saved.borrow_mut() = None;
                    // Keep the guard active while the list is rebuilt so the
                    // rebuild cannot select and open a group by itself. The
                    // teardown may already have cleared it.
                    renaming_saved.set(true);
                    refresh_groups();
                    refresh_entries();
                    renaming_saved.set(false);
                    save_toast.add_toast(adw::Toast::new(crate::i18n::tr("Group renamed")));
                },
                move || {
                    rename_mode_canceled.set(false);
                    renaming_canceled.set(false);
                    *active_canceled.borrow_mut() = None;
                    *active_row_canceled.borrow_mut() = None;
                    // Drop the row selection as well: otherwise the group that
                    // was being renamed stays selected and a later click on it
                    // would not emit row-selected again, so it would never open.
                    group_list_canceled.unselect_all();
                },
            );
            match started {
                Some(cancel) => {
                    *active_started.borrow_mut() = Some(cancel);
                }
                None => {
                    *active_row_started.borrow_mut() = None;
                    renaming_started.set(false);
                    rename_mode_failed.set(false);
                    toast_overlay.add_toast(adw::Toast::new(
                        crate::i18n::tr("Unable to edit the name of this group"),
                    ));
                }
            }
        })
    };
    *edit_group_action.borrow_mut() = Some(start_group_rename.clone());

    {
        let sidebar_stack = sidebar_stack.clone();
        let sidebar_page = sidebar_page.clone();
        let back_btn = back_btn.clone();
        let group_list = group_list.clone();
        let toast_overlay = toast_overlay.clone();
        let rename_mode = rename_mode.clone();
        let renaming_now = renaming_now.clone();
        edit_group_btn.connect_clicked(move |_| {
            if !db::is_open() || renaming_now.get() {
                return;
            }
            // The pencil only arms the "edit names" mode: the editor opens on
            // the group the user clicks next, rather than renaming whichever
            // group happened to be selected before.
            sidebar_stack.set_visible_child_name("groups");
            back_btn.set_visible(false);
            sidebar_page.set_title(crate::i18n::tr("Groups"));
            let was_armed = rename_mode.get();
            rename_mode.set(!was_armed);
            if was_armed {
                toast_overlay.add_toast(adw::Toast::new(
                    crate::i18n::tr("Rename mode disabled"),
                ));
                return;
            }
            toast_overlay.add_toast(adw::Toast::new(
                crate::i18n::tr("Click a group to rename"),
            ));
            // Let a click on the already-selected row register as a new
            // selection instead of being swallowed by the ListBox.
            group_list.unselect_all();
        });
    }

    let clear_editor: Rc<dyn Fn()> = {
        let content_title = content_title.clone();
        let selected_entry = selected_entry.clone();
        let show_empty_state = show_empty_state.clone();
        Rc::new(move || {
            *selected_entry.borrow_mut() = None;
            // The sidebar returns to the groups page on lock, which lists both
            // groups and ungrouped entries. Callers that keep the entries page
            // refresh it right after and replace this placeholder.
            show_empty_state(crate::i18n::tr("Select an entry or group"));
            content_title.set_title("");
            content_title.set_subtitle("");
        })
    };

    let show_editor: Rc<dyn Fn(db::EntryInfo)> = {
        let editor_host = editor_host.clone();
        let content_actions = content_actions.clone();
        let content_title = content_title.clone();
        let content_icon_host = content_icon_host.clone();
        let window = window.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        let split_view = split_view.clone();
        let clear_editor = clear_editor.clone();
        let entries_list = entries_list.clone();
        let group_list = group_list.clone();
        Rc::new(move |entry: db::EntryInfo| {
            let edit = db::entry_edit(&entry.uuid)
                .unwrap_or_else(|| db::EntryEdit::from_info(&entry));
            content_title.set_title(&entry.title);
            content_title.set_subtitle("");
            set_header_icon(&content_icon_host, entry_user_icon_image(&entry));
            let window2 = window.clone();
            let refresh_entries = refresh_entries.clone();
            let toast_overlay = toast_overlay.clone();
            let cancel_editor = clear_editor.clone();
            let cancel_entries = entries_list.clone();
            let cancel_groups = group_list.clone();
            let editor = crate::gui::entry_editor::build_embedded(
                &window,
                &content_actions,
                edit,
                move |edit| match db::save_entry_edit(&edit) {
                    Ok(uuid) => {
                        let _ = db::save();
                        let refresh = refresh_entries.clone();
                        glib::idle_add_local_once(move || refresh());
                        toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Entry updated")));
                        Ok(uuid)
                    }
                    Err(e) => {
                        show_error(&window2, crate::i18n::tr("Could not update entry"), &e);
                        Err(e)
                    }
                },
                move || {
                    cancel_entries.unselect_all();
                    cancel_groups.unselect_all();
                    cancel_editor();
                },
            );
            while let Some(child) = editor_host.first_child() {
                editor_host.remove(&child);
            }
            editor_host.append(&editor);
            // Selecting an entry pushes the editor over the sidebar, just like
            // a navigation page on a phone. In the expanded layout this flag
            // has no visual effect, but it means narrowing the window while an
            // entry is open keeps showing the editor instead of jumping back
            // to the sidebar.
            split_view.set_show_content(true);
        })
    };

    let show_new_editor: Rc<dyn Fn()> = {
        let editor_host = editor_host.clone();
        let content_actions = content_actions.clone();
        let content_title = content_title.clone();
        let content_icon_host = content_icon_host.clone();
        let window = window.clone();
        let selected_group = selected_group.clone();
        let pending_select = pending_select.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        let split_view = split_view.clone();
        let clear_editor = clear_editor.clone();
        let entries_list = entries_list.clone();
        let group_list = group_list.clone();
        Rc::new(move || {
            let group = selected_group.borrow().clone();
            // The search pseudo-group has no on-disk path: new entries from
            // there go to the database root.
            let group = if group == "(all)" {
                String::new()
            } else {
                group
            };
            content_title.set_title(crate::i18n::tr("New entry"));
            content_title.set_subtitle("");
            set_header_icon(&content_icon_host, None);
            let window2 = window.clone();
            let pending_select = pending_select.clone();
            let refresh_groups = refresh_groups.clone();
            let refresh_entries = refresh_entries.clone();
            let toast_overlay = toast_overlay.clone();
            let cancel_editor = clear_editor.clone();
            let cancel_entries = entries_list.clone();
            let cancel_groups = group_list.clone();
            let editor = crate::gui::entry_editor::build_embedded(
                &window,
                &content_actions,
                db::EntryEdit::new(&group),
                move |edit| match db::save_entry_edit(&edit) {
                    Ok(uuid) => {
                        let _ = db::save();
                        *pending_select.borrow_mut() = Some(uuid.clone());
                        let refresh = refresh_entries.clone();
                        let groups = refresh_groups.clone();
                        glib::idle_add_local_once(move || {
                            groups();
                            refresh();
                        });
                        toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Entry added")));
                        Ok(uuid)
                    }
                    Err(e) => {
                        show_error(&window2, crate::i18n::tr("Could not add entry"), &e);
                        Err(e)
                    }
                },
                move || {
                    cancel_entries.unselect_all();
                    cancel_groups.unselect_all();
                    cancel_editor();
                },
            );
            while let Some(child) = editor_host.first_child() {
                editor_host.remove(&child);
            }
            editor_host.append(&editor);
            // Selecting an entry pushes the editor over the sidebar, just like
            // a navigation page on a phone. In the expanded layout this flag
            // has no visual effect, but it means narrowing the window while an
            // entry is open keeps showing the editor instead of jumping back
            // to the sidebar.
            split_view.set_show_content(true);
        })
    };

    // New group, reached from the add menu.
    {
        let window = window.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let refresh_groups = refresh_groups.clone();
        let toast_overlay = toast_overlay.clone();
        add_group_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("New group"), crate::i18n::tr("No databases open"));
                return;
            }
            // A group created from a group page becomes a child of that
            // group; from the groups page it is created at the root.
            let mut parent = if sidebar_stack.visible_child_name().as_deref() == Some("entries") {
                selected_group.borrow().clone()
            } else {
                String::new()
            };
            if parent == "(all)" {
                parent.clear();
            }
            let window2 = window.clone();
            let parent2 = parent.clone();
            let refresh_groups = refresh_groups.clone();
            let toast_overlay = toast_overlay.clone();
            ask_text(
                &window,
                crate::i18n::tr("New group"),
                crate::i18n::tr("Enter the name of the new group"),
                crate::i18n::tr("Group name"),
                move |name| {
                    let path = if parent2.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent2}/{name}")
                    };
                    if db::group_names()
                        .iter()
                        .any(|group| group.eq_ignore_ascii_case(&path))
                    {
                        show_error(
                            &window2,
                            crate::i18n::tr("New group"),
                            crate::i18n::tr("A group with that name already exists"),
                        );
                        return;
                    }
                    match db::add_group(&name, &parent2) {
                        Ok(()) => {
                            let _ = db::save();
                            refresh_groups();
                            toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Group created")));
                        }
                        Err(error) => show_error(&window2, crate::i18n::tr("Unable to create group"), &error),
                    }
                },
            );
        });
    }

    // Paste the in-app clipboard into the current group (or root).
    {
        let window = window.clone();
        let entry_clipboard = entry_clipboard.clone();
        let add_paste_row = add_paste_row.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        paste_btn.connect_clicked(move |_| {
            let Some(clipboard) = entry_clipboard.borrow().clone() else {
                return;
            };
            if clipboard.entries.is_empty() && clipboard.groups.is_empty() {
                return;
            }
            let mut target = if sidebar_stack.visible_child_name().as_deref() == Some("entries") {
                selected_group.borrow().clone()
            } else {
                String::new()
            };
            if target == "(all)" {
                target.clear();
            }

            let mut moved_entries = 0usize;
            let mut moved_groups = 0usize;
            if !clipboard.entries.is_empty() {
                let result = if clipboard.cut {
                    db::move_entries_to_group(&clipboard.entries, &target)
                } else {
                    db::copy_entries_to_group(&clipboard.entries, &target)
                };
                match result {
                    Ok(count) => moved_entries = count,
                    Err(error) => {
                        show_error(&window, crate::i18n::tr("Unable to paste entries"), &error);
                        return;
                    }
                }
            }
            if !clipboard.groups.is_empty() {
                let result = if clipboard.cut {
                    db::move_groups_to_group(&clipboard.groups, &target)
                } else {
                    db::copy_groups(&clipboard.groups, &target)
                };
                match result {
                    Ok(count) => moved_groups = count,
                    Err(error) => {
                        show_error(&window, crate::i18n::tr("Unable to paste groups"), &error);
                        return;
                    }
                }
            }

            if clipboard.cut {
                *entry_clipboard.borrow_mut() = None;
                add_paste_row.set_sensitive(false);
            }
            refresh_groups();
            refresh_entries();
            let summary = describe_selection(moved_entries, moved_groups);
            let text = if clipboard.cut {
                crate::i18n::tr_fmt("{} moved", &[summary])
            } else {
                crate::i18n::tr_fmt("{} pasted", &[summary])
            };
            toast_overlay.add_toast(adw::Toast::new(&text));
        });
    }

    // Group selection -> entries page; ungrouped entry selection -> editor
    {
        let selected_group = selected_group.clone();
        let refresh_entries = refresh_entries.clone();
        let group_paths = group_paths.clone();
        let root_entry_uuids = root_entry_uuids.clone();
        let selected_entry = selected_entry.clone();
        let show_editor = show_editor.clone();
        let sidebar_stack = sidebar_stack.clone();
        let back_btn = back_btn.clone();
        let sidebar_page = sidebar_page.clone();
        let selection_mode = selection_mode.clone();
        let rename_mode = rename_mode.clone();
        let renaming_now = renaming_now.clone();
        let active_rename = active_rename.clone();
        let active_rename_row = active_rename_row.clone();
        let edit_group_action = edit_group_action.clone();
        group_list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return; };
            let index = row.index() as usize;
            let group = group_paths.borrow().get(index).cloned();
            if renaming_now.get() {
                // Selection changes emitted by the editing row itself are not
                // a request to do anything.
                let same_row = active_rename_row
                    .borrow()
                    .as_ref()
                    .is_some_and(|active| active == row);
                if same_row {
                    return;
                }
                // The user clicked another row while a name was being edited.
                // Tear the old editor down first; otherwise it stays attached
                // to a row that no longer owns the focus and the window looks
                // frozen. In rename mode, continue with the clicked group.
                let was_armed = rename_mode.get();
                let target = group.clone();
                let handle = active_rename.borrow_mut().take();
                if let Some(cancel) = handle {
                    cancel();
                }
                *active_rename_row.borrow_mut() = None;
                renaming_now.set(false);
                let Some((path, name)) = target else {
                    return;
                };
                if was_armed {
                    // Canceling the previous editor disarms rename mode. Re-arm
                    // it immediately so a fast click on a third row during the
                    // idle gap is still treated as a rename, not as an open.
                    rename_mode.set(true);
                    let action = edit_group_action.borrow().clone();
                    if let Some(action) = action {
                        // Run one cycle later: the previous editor is fully
                        // removed by then.
                        glib::idle_add_local_once(move || action(path));
                    }
                } else {
                    // Rename mode was not armed, so this is a normal click on
                    // another group: open it once the old editor is gone.
                    let selected_group = selected_group.clone();
                    let sidebar_stack = sidebar_stack.clone();
                    let back_btn = back_btn.clone();
                    let sidebar_page = sidebar_page.clone();
                    let refresh_entries = refresh_entries.clone();
                    glib::idle_add_local_once(move || {
                        *selected_group.borrow_mut() = path;
                        sidebar_page.set_title(&name);
                        sidebar_stack.set_visible_child_name("entries");
                        back_btn.set_visible(true);
                        refresh_entries();
                    });
                }
                return;
            }
            if selection_mode.get() {
                return;
            }
            if rename_mode.get() {
                if let Some((path, _)) = group {
                    if let Some(action) = edit_group_action.borrow().as_ref() {
                        action(path);
                    }
                }
                return;
            }
            let Some((path, name)) = group else {
                // Rows below the groups are the entries stored in the database
                // root. Selecting one opens it without leaving the groups page.
                let groups_len = group_paths.borrow().len();
                let uuid = root_entry_uuids
                    .borrow()
                    .get(index.saturating_sub(groups_len))
                    .cloned();
                if let Some(entry) = uuid.and_then(|uuid| db::entry_info_by_uuid(&uuid)) {
                    *selected_entry.borrow_mut() = Some(entry.clone());
                    show_editor(entry);
                }
                return;
            };
            *selected_group.borrow_mut() = path;
            sidebar_page.set_title(&name);
            sidebar_stack.set_visible_child_name("entries");
            back_btn.set_visible(true);
            refresh_entries();
        });
    }

    // Back from the entries page to the groups page
    {
        let sidebar_stack = sidebar_stack.clone();
        let back_btn_cb = back_btn.clone();
        let group_list = group_list.clone();
        let sidebar_page = sidebar_page.clone();
        let search_field = search_field.clone();
        let search_entry = search_entry.clone();
        let show_empty_state = show_empty_state.clone();
        let selected_entry = selected_entry.clone();
        let selected_group = selected_group.clone();
        let content_title = content_title.clone();
        let content_icon_host = content_icon_host.clone();
        let select_button = select_button.clone();
        back_btn.connect_clicked(move |_| {
            // Leaving the entries page also leaves selection and search mode.
            select_button.set_active(false);
            search_entry.set_text("");
            search_field.set_visible(false);
            *selected_group.borrow_mut() = String::new();
            sidebar_stack.set_visible_child_name("groups");
            back_btn_cb.set_visible(false);
            sidebar_page.set_title(crate::i18n::tr("Groups"));
            // Going back deselects the entry: the content follows the sidebar
            // and shows the placeholder again.
            *selected_entry.borrow_mut() = None;
            content_title.set_title("");
            content_title.set_subtitle("");
            set_header_icon(&content_icon_host, None);
            show_empty_state(crate::i18n::tr("Select an entry or group"));
            // Allow re-entering the same group: the row has to stop being the
            // selected one, otherwise its "selected" signal never fires again.
            group_list.unselect_all();
        });
    }

    // Inline search: the header icon reveals the field below the header bar;
    // Enter hides it again while keeping the filter applied to the list.
    {
        let search_field = search_field.clone();
        let search_entry = search_entry.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let sidebar_page = sidebar_page.clone();
        let back_btn = back_btn.clone();
        let refresh_entries = refresh_entries.clone();
        let selection_mode = selection_mode.clone();
        let select_button = select_button.clone();
        let entries_list = entries_list.clone();
        let click_search_field = search_field.clone();
        let click_search_entry = search_entry.clone();
        let click_selected_group = selected_group.clone();
        let click_sidebar_stack = sidebar_stack.clone();
        let click_sidebar_page = sidebar_page.clone();
        let click_back_btn = back_btn.clone();
        let click_refresh_entries = refresh_entries.clone();
        let click_selection_mode = selection_mode.clone();
        let click_select_button = select_button.clone();
        search_button.connect_clicked(move |_| {
            if !db::is_open() {
                return;
            }
            if click_selection_mode.get() {
                click_select_button.set_active(false);
            }
            if click_sidebar_stack.visible_child_name().as_deref() == Some("groups") {
                *click_selected_group.borrow_mut() = "(all)".to_string();
                click_sidebar_page.set_title(crate::i18n::tr("Search"));
                click_back_btn.set_visible(true);
                click_sidebar_stack.set_visible_child_name("entries");
                click_refresh_entries();
            }
            click_search_field.set_visible(true);
            let search_entry = click_search_entry.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                search_entry.grab_focus();
            });
        });

        let search_entry_signal = search_entry.clone();
        let refresh_entries_signal = refresh_entries.clone();
        search_entry_signal.connect_search_changed(move |_| refresh_entries_signal());

        let field = search_field.clone();
        let list = entries_list.clone();
        search_entry.connect_activate(move |_| {
            field.set_visible(false);
            list.grab_focus();
        });

        let field = search_field.clone();
        search_entry.connect_stop_search(move |entry| {
            entry.set_text("");
            field.set_visible(false);
        });
    }

    // Entry selection -> embedded editor
    {
        let entries_cache = entries_cache.clone();
        let selected_entry = selected_entry.clone();
        let show_editor = show_editor.clone();
        let selection_mode = selection_mode.clone();
        entries_list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return; };
            if selection_mode.get() {
                return;
            }
            let index = row.index() as usize;
            let entry = entries_cache.borrow().get(index).cloned();
            if let Some(entry) = entry {
                *selected_entry.borrow_mut() = Some(entry.clone());
                show_editor(entry);
            }
        });
    }

    // Collapsed layout: when the editor's back button returns to the sidebar,
    // drop the row selection so tapping the same entry opens it again.
    {
        let entries_list = entries_list.clone();
        let group_list = group_list.clone();
        split_view.connect_show_content_notify(move |split| {
            if split.is_collapsed() && !split.shows_content() {
                entries_list.unselect_all();
                group_list.unselect_all();
            }
        });
    }

    // -----------------------------------------------------------------
    // Multi-selection
    // -----------------------------------------------------------------

    // Reads the entries and groups selected in either sidebar page. Root
    // entries are listed in the groups page, so both lists have to be
    // inspected; group rows are distinguished from root entry rows by their
    // position in `group_paths`.
    let collect_selected: Rc<dyn Fn() -> SelectedItems> = {
        let entries_list = entries_list.clone();
        let entries_cache = entries_cache.clone();
        let group_list = group_list.clone();
        let group_paths = group_paths.clone();
        let root_entry_uuids = root_entry_uuids.clone();
        Rc::new(move || {
            let mut selected = SelectedItems::default();
            for row in entries_list.selected_rows() {
                if let Some(entry) = entries_cache.borrow().get(row.index() as usize) {
                    selected.entries.push(entry.clone());
                }
            }
            let paths = group_paths.borrow().clone();
            let groups_len = paths.len();
            for row in group_list.selected_rows() {
                let index = row.index() as usize;
                if index < groups_len {
                    if let Some((path, _)) = paths.get(index) {
                        selected.groups.push(path.clone());
                    }
                    continue;
                }
                let uuid = root_entry_uuids
                    .borrow()
                    .get(index - groups_len)
                    .cloned();
                if let Some(entry) = uuid.and_then(|uuid| db::entry_info_by_uuid(&uuid)) {
                    selected.entries.push(entry);
                }
            }
            selected
        })
    };

    let update_selection_bar: Rc<dyn Fn()> = {
        let selection_mode = selection_mode.clone();
        let selection_bar = selection_bar.clone();
        let selection_count = selection_count.clone();
        let collect_selected = collect_selected.clone();
        Rc::new(move || {
            if !selection_mode.get() {
                selection_bar.set_visible(false);
                return;
            }
            let selected = collect_selected();
            let count = selected.entries.len() + selected.groups.len();
            selection_bar.set_visible(count > 0);
            if count > 0 {
                let text = if count == 1 {
                    crate::i18n::tr("1 item selected").to_string()
                } else {
                    crate::i18n::tr_fmt("{} items selected", &[count.to_string()])
                };
                selection_count.set_text(&text);
            }
        })
    };

    {
        let update_selection_bar = update_selection_bar.clone();
        let entries_for_sync = entries_list.clone();
        let group_for_sync = group_list.clone();
        entries_list.connect_selected_rows_changed(move |_| {
            sync_row_checks(&entries_for_sync);
            sync_row_checks(&group_for_sync);
            update_selection_bar();
        });
    }
    {
        let update_selection_bar = update_selection_bar.clone();
        let entries_for_sync = entries_list.clone();
        let group_for_sync = group_list.clone();
        group_list.connect_selected_rows_changed(move |_| {
            sync_row_checks(&entries_for_sync);
            sync_row_checks(&group_for_sync);
            update_selection_bar();
        });
    }

    // Toggle selection mode; both entries and groups become selectable.
    {
        let selection_mode = selection_mode.clone();
        let entries_list = entries_list.clone();
        let group_list = group_list.clone();
        let selection_bar = selection_bar.clone();
        select_button.connect_toggled(move |button| {
            let active = button.is_active();
            selection_mode.set(active);
            // Keep both lists in a clean state when entering or leaving.
            entries_list.unselect_all();
            group_list.unselect_all();
            set_row_checks_visible(&entries_list, active);
            set_row_checks_visible(&group_list, active);
            if active {
                entries_list.set_selection_mode(gtk4::SelectionMode::Multiple);
                group_list.set_selection_mode(gtk4::SelectionMode::Multiple);
            } else {
                entries_list.set_selection_mode(gtk4::SelectionMode::Single);
                group_list.set_selection_mode(gtk4::SelectionMode::Single);
                selection_bar.set_visible(false);
            }
        });
    }

    // Clear selection without leaving selection mode.
    {
        let entries_list = entries_list.clone();
        let group_list = group_list.clone();
        let selection_bar = selection_bar.clone();
        clear_selection_btn.connect_clicked(move |_| {
            entries_list.unselect_all();
            group_list.unselect_all();
            selection_bar.set_visible(false);
        });
    }

    // Cut/copy fill the in-app clipboard; the add menu exposes Paste.
    {
        let collect_selected = collect_selected.clone();
        let entry_clipboard = entry_clipboard.clone();
        let add_paste_row = add_paste_row.clone();
        let toast_overlay = toast_overlay.clone();
        cut_selection_btn.connect_clicked(move |_| {
            let SelectedItems { entries, groups } = collect_selected();
            if entries.is_empty() && groups.is_empty() {
                return;
            }
            let entry_count = entries.len();
            let group_count = groups.len();
            let uuids = entries.into_iter().map(|entry| entry.uuid).collect();
            *entry_clipboard.borrow_mut() = Some(SelectionClipboard {
                cut: true,
                entries: uuids,
                groups,
            });
            add_paste_row.set_sensitive(true);
            toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                "{} cut",
                &[describe_selection(entry_count, group_count)],
            )));
        });
    }
    {
        let collect_selected = collect_selected.clone();
        let entry_clipboard = entry_clipboard.clone();
        let add_paste_row = add_paste_row.clone();
        let toast_overlay = toast_overlay.clone();
        copy_selection_btn.connect_clicked(move |_| {
            let SelectedItems { entries, groups } = collect_selected();
            if entries.is_empty() && groups.is_empty() {
                return;
            }
            let entry_count = entries.len();
            let group_count = groups.len();
            let uuids = entries.into_iter().map(|entry| entry.uuid).collect();
            *entry_clipboard.borrow_mut() = Some(SelectionClipboard {
                cut: false,
                entries: uuids,
                groups,
            });
            add_paste_row.set_sensitive(true);
            toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                "{} copied",
                &[describe_selection(entry_count, group_count)],
            )));
        });
    }

    // Delete the selected entries and groups, using the database recycle bin
    // by default.
    {
        let window = window.clone();
        let collect_selected = collect_selected.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let clear_editor = clear_editor.clone();
        let toast_overlay = toast_overlay.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let back_btn = back_btn.clone();
        let sidebar_page = sidebar_page.clone();
        delete_selection_btn.connect_clicked(move |_| {
            let SelectedItems { entries, groups } = collect_selected();
            if entries.is_empty() && groups.is_empty() {
                return;
            }
            let entry_count = entries.len();
            let group_count = groups.len();
            let uuids: Vec<String> = entries.into_iter().map(|entry| entry.uuid).collect();
            let recycle = db::database_settings()
                .map(|settings| settings.recycle_bin)
                .unwrap_or(true);
            // Groups already inside the recycle bin are deleted permanently
            // even when the bin is enabled, so the confirmation must say so.
            let trash_path = db::recycle_bin_path();
            let inside_trash = groups
                .iter()
                .filter(|path| {
                    trash_path
                        .as_deref()
                        .is_some_and(|trash| *path == trash || path.starts_with(&format!("{trash}/")))
                })
                .count();
            // Groups are always confirmed because the whole subtree goes away.
            let needs_confirmation = group_count > 0
                || !recycle
                || crate::core::config::load().confirm_move_to_recycle_bin;

            let window2 = window.clone();
            let refresh_groups = refresh_groups.clone();
            let refresh_entries = refresh_entries.clone();
            let clear_editor = clear_editor.clone();
            let toast_overlay = toast_overlay.clone();
            let selected_group = selected_group.clone();
            let sidebar_stack = sidebar_stack.clone();
            let back_btn = back_btn.clone();
            let sidebar_page = sidebar_page.clone();
            let perform: Rc<dyn Fn()> = Rc::new(move || {
                let mut total = 0usize;
                let mut to_trash = true;
                if !uuids.is_empty() {
                    match db::delete_entries(&uuids) {
                        Ok(result) => {
                            total += result.count;
                            to_trash &= result.to_trash;
                        }
                        Err(error) => {
                            show_error(
                                &window2,
                                crate::i18n::tr("Unable to delete entries"),
                                &error,
                            );
                            return;
                        }
                    }
                }
                if !groups.is_empty() {
                    match db::delete_groups(&groups) {
                        Ok(result) => {
                            total += result.count;
                            to_trash &= result.to_trash;
                        }
                        Err(error) => {
                            show_error(
                                &window2,
                                crate::i18n::tr("Unable to delete groups"),
                                &error,
                            );
                            return;
                        }
                    }
                }

                // If the open group was deleted (or lives inside a deleted
                // group), return to the groups page.
                let current = selected_group.borrow().clone();
                if !current.is_empty()
                    && current != "(all)"
                    && groups
                        .iter()
                        .any(|path| current == *path || current.starts_with(&format!("{path}/")))
                {
                    *selected_group.borrow_mut() = String::new();
                    sidebar_stack.set_visible_child_name("groups");
                    back_btn.set_visible(false);
                    sidebar_page.set_title(crate::i18n::tr("Groups"));
                }

                clear_editor();
                refresh_groups();
                refresh_entries();
                let message = if to_trash {
                    crate::i18n::tr_fmt("{} item(s) moved to the trash", &[total.to_string()])
                } else {
                    crate::i18n::tr_fmt("{} item(s) deleted", &[total.to_string()])
                };
                toast_overlay.add_toast(adw::Toast::new(&message));
            });

            if needs_confirmation {
                let summary = describe_selection(entry_count, group_count);
                let body = if !recycle || inside_trash == group_count {
                    let note = if group_count > 0 {
                        crate::i18n::tr(" Groups and all their contents will be deleted.")
                    } else {
                        ""
                    };
                    crate::i18n::tr_fmt("Permanently delete {}?{}", &[summary.clone(), note.to_string()])
                } else if inside_trash > 0 {
                    crate::i18n::tr_fmt(
                        "Delete {}? Groups outside the trash will be moved to the trash \
                         and those already in it will be permanently deleted.",
                        &[summary.clone()],
                    )
                } else {
                    let note = if group_count > 0 {
                        crate::i18n::tr(" Groups and all their contents will be moved.")
                    } else {
                        ""
                    };
                    crate::i18n::tr_fmt("Move {} to the trash?{}", &[summary.clone(), note.to_string()])
                };
                let perform = perform.clone();
                confirm(&window, crate::i18n::tr("Delete items"), &body, move || perform());
            } else {
                perform();
            }
        });
    }

    // -----------------------------------------------------------------
    // Header actions
    // -----------------------------------------------------------------

    // Open database: choose the file and then enter its password on the same
    // unlock page used when the application starts. No extra password dialog.
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let key_file = key_file.clone();
        let key_sub = key_sub.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        open_btn.connect_clicked(move |_| {
            let parent = window.clone();
            let view_stack = view_stack.clone();
            let pending_path = pending_path.clone();
            let pending_create = pending_create.clone();
            let title_label = title_label.clone();
            let key_file = key_file.clone();
            let key_sub = key_sub.clone();
            let pwd_entry = pwd_entry.clone();
            let reveal_btn = reveal_btn.clone();
            let set_unlock_mode = set_unlock_mode.clone();
            open_file(&parent, crate::i18n::tr("Open Database"), move |path| {
                let display = path.to_string_lossy().to_string();
                *pending_path.borrow_mut() = display.clone();
                pending_create.set(false);
                set_unlock_mode(false);
                title_label.set_text(&database_name(&display));
                *key_file.borrow_mut() = None;
                key_sub.set_text(crate::i18n::tr("Select key file"));
                pwd_entry.set_text("");
                pwd_entry.set_visibility(false);
                reveal_btn.set_icon_name("view-reveal-symbolic");
                view_stack.set_visible_child_name("unlock");
                let entry = pwd_entry.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                    entry.grab_focus();
                });
            });
        });
    }

    // Locked-header split button opens the file chooser
    {
        let open_btn = open_btn.clone();
        locked_open_btn.connect_clicked(move |_| open_btn.emit_clicked());
    }

    // Locked-header new button creates a database from the unlock screen
    {
        let new_btn = new_btn.clone();
        locked_new_btn.connect_clicked(move |_| new_btn.emit_clicked());
    }

    // New database: choose the destination and then set its master password on
    // the same unlock page. No extra password dialog.
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let key_file = key_file.clone();
        let key_sub = key_sub.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        new_btn.connect_clicked(move |_| {
            let parent = window.clone();
            let view_stack = view_stack.clone();
            let pending_path = pending_path.clone();
            let pending_create = pending_create.clone();
            let title_label = title_label.clone();
            let key_file = key_file.clone();
            let key_sub = key_sub.clone();
            let pwd_entry = pwd_entry.clone();
            let reveal_btn = reveal_btn.clone();
            let set_unlock_mode = set_unlock_mode.clone();
            save_file(&parent, crate::i18n::tr("New Database"), "database.kdbx", move |path| {
                let display = path.to_string_lossy().to_string();
                *pending_path.borrow_mut() = display.clone();
                pending_create.set(true);
                set_unlock_mode(true);
                title_label.set_text(&database_name(&display));
                *key_file.borrow_mut() = None;
                key_sub.set_text(crate::i18n::tr("Select key file"));
                pwd_entry.set_text("");
                pwd_entry.set_visibility(false);
                reveal_btn.set_icon_name("view-reveal-symbolic");
                view_stack.set_visible_child_name("unlock");
                let entry = pwd_entry.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                    entry.grab_focus();
                });
            });
        });
    }

    // Save
    {
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        save_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Save"), crate::i18n::tr("No database is open"));
                return;
            }
            match db::save() {
                Ok(()) => toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Database saved"))),
                Err(e) => show_error(&window, crate::i18n::tr("Could not save"), &e),
            }
        });
    }

    // Full lock: closes the database and returns to the master-password page
    // (or the welcome page when no vault is remembered).
    let full_lock_ui: Rc<dyn Fn()> = {
        let view_stack = view_stack.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        let group_list = group_list.clone();
        let group_paths = group_paths.clone();
        let selected_group = selected_group.clone();
        let sidebar_stack = sidebar_stack.clone();
        let sidebar_page = sidebar_page.clone();
        let back_btn = back_btn.clone();
        let search_entry = search_entry.clone();
        let search_field = search_field.clone();
        let select_button = select_button.clone();
        let entry_clipboard = entry_clipboard.clone();
        let add_paste_row = add_paste_row.clone();
        let entries_cache = entries_cache.clone();
        let clear_editor = clear_editor.clone();
        let clear_entries_ui = clear_entries_ui.clone();
        let split_view = split_view.clone();
        Rc::new(move || {
            db::lock();
            select_button.set_active(false);
            // Start the next unlock at the sidebar, not on a stale editor.
            split_view.set_show_content(false);
            search_entry.set_text("");
            search_field.set_visible(false);
            *entry_clipboard.borrow_mut() = None;
            add_paste_row.set_sensitive(false);
            while let Some(child) = group_list.first_child() {
                group_list.remove(&child);
            }
            group_paths.borrow_mut().clear();
            *selected_group.borrow_mut() = String::new();
            sidebar_stack.set_visible_child_name("groups");
            sidebar_page.set_title(crate::i18n::tr("Groups"));
            back_btn.set_visible(false);
            entries_cache.borrow_mut().clear();
            clear_entries_ui();
            clear_editor();
            pwd_entry.set_text("");
            pwd_entry.set_visibility(false);
            reveal_btn.set_icon_name("view-reveal-symbolic");
            pending_create.set(false);
            set_unlock_mode(false);
            let cfg = crate::core::config::load();
            *pending_path.borrow_mut() = cfg.last_database.clone();
            title_label.set_text(&database_name(&cfg.last_database));
            if cfg.last_database.is_empty() {
                view_stack.set_visible_child_name("welcome");
            } else {
                view_stack.set_visible_child_name("unlock");
            }
        })
    };

    // UI lock: keeps the database decrypted in memory so the Secret Service
    // bridge and the browser extension keep working, but hides the interface
    // behind the PIN/password configured in Preferences.
    let ui_lock_ui: Rc<dyn Fn()> = {
        let view_stack = view_stack.clone();
        let ui_pin_entry = ui_pin_entry.clone();
        Rc::new(move || {
            ui_pin_entry.set_text("");
            view_stack.set_visible_child_name("ui_lock");
            let entry = ui_pin_entry.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                entry.grab_focus();
            });
        })
    };

    let lock_ui: Rc<dyn Fn()> = {
        let full_lock_ui = full_lock_ui.clone();
        let ui_lock_ui = ui_lock_ui.clone();
        Rc::new(move || {
            let cfg = crate::core::config::load();
            if cfg.keep_database_open && !cfg.ui_lock_hash.is_empty() && db::is_open() {
                ui_lock_ui();
            } else {
                full_lock_ui();
            }
        })
    };

    // Locks the interface right before the window is hidden, when the user
    // chose to require the UI lock secret again after reopening the window
    // from the tray icon or the GNOME Shell extension.
    let lock_ui_on_hide: Rc<dyn Fn()> = {
        let ui_lock_ui = ui_lock_ui.clone();
        Rc::new(move || {
            let cfg = crate::core::config::load();
            if cfg.ui_lock_on_hide
                && cfg.keep_database_open
                && !cfg.ui_lock_hash.is_empty()
                && db::is_open()
            {
                ui_lock_ui();
            }
        })
    };

    // Locks the interface when the window is brought to the foreground during
    // a desktop session, so reopening the app from the tray/dock always asks
    // for the UI lock secret even when the vault stayed unlocked in memory.
    let foreground_lock: Rc<dyn Fn()> = {
        let view_stack = view_stack.clone();
        let ui_lock_ui = ui_lock_ui.clone();
        Rc::new(move || {
            let cfg = crate::core::config::load();
            let name = view_stack.visible_child_name();
            let already_locked = matches!(
                name.as_deref(),
                Some("ui_lock") | Some("unlock") | Some("welcome")
            );
            if cfg.keep_database_open
                && !cfg.ui_lock_hash.is_empty()
                && db::is_open()
                && !already_locked
            {
                ui_lock_ui();
            }
        })
    };

    let show_window: Rc<dyn Fn()> = {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let ui_pin_entry = ui_pin_entry.clone();
        let last_activity = last_activity.clone();
        let foreground_lock = foreground_lock.clone();
        Rc::new(move || {
            *last_activity.borrow_mut() = std::time::Instant::now();
            // Reopening from the tray, dock or Quick Settings is a new access:
            // lock first, then show the window on the lock page. A visible
            // dialog of this same app means the user is already here, so it is
            // not a fresh foreground access.
            let dialog_open = window
                .application()
                .map(|app| app.windows().iter().any(|w| w != &window && w.is_visible()))
                .unwrap_or(false);
            let returning_to_foreground =
                (!window.is_visible() || !window.is_active()) && !dialog_open;
            if returning_to_foreground {
                foreground_lock();
            }
            window.set_visible(true);
            window.present();
            // Reopening a hidden window must keep the UI lock page and put the
            // cursor back in the PIN/password field.
            if view_stack.visible_child_name().as_deref() == Some("ui_lock") {
                let entry = ui_pin_entry.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                    entry.grab_focus();
                });
            }
        })
    };

    // Activating the app from the dock/launcher goes through GApplication's
    // `activate` signal, which cannot reach the closure above. Expose it as an
    // action so that path also asks for the UI lock secret when needed.
    {
        let show_window = show_window.clone();
        add_action(&window, "app_foreground", move || show_window());
    }

    let toggle_window: Rc<dyn Fn()> = {
        let window = window.clone();
        let show_window = show_window.clone();
        let lock_ui_on_hide = lock_ui_on_hide.clone();
        Rc::new(move || {
            if window.is_visible() {
                lock_ui_on_hide();
                window.set_visible(false);
            } else {
                show_window();
            }
        })
    };
    {
        let lock_ui = lock_ui.clone();
        lock_btn.connect_clicked(move |_| lock_ui());
    }

    // UI lock page: unlock with the PIN/password, or drop the vault entirely.
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let ui_pin_entry = ui_pin_entry.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let last_activity = last_activity.clone();
        ui_unlock_btn.connect_clicked(move |_| {
            if !db::is_open() {
                // The vault was closed in the meantime (for example by the
                // browser integration): fall back to the master password.
                view_stack.set_visible_child_name("unlock");
                return;
            }
            let secret = ui_pin_entry.text().to_string();
            if crate::core::config::verify_ui_lock_secret(&secret) {
                ui_pin_entry.set_text("");
                view_stack.set_visible_child_name("main");
                *last_activity.borrow_mut() = std::time::Instant::now();
                refresh_groups();
                refresh_entries();
            } else {
                ui_pin_entry.set_text("");
                show_error(
                    &window,
                    crate::i18n::tr("Incorrect password"),
                    crate::i18n::tr("The lock screen password or PIN does not match."),
                );
            }
        });
    }
    {
        let ui_pin_entry = ui_pin_entry.clone();
        let ui_unlock_btn = ui_unlock_btn.clone();
        ui_pin_entry.connect_activate(move |_| ui_unlock_btn.emit_clicked());
    }
    {
        let full_lock_ui = full_lock_ui.clone();
        ui_full_lock_btn.connect_clicked(move |_| full_lock_ui());
    }

    // Unlock button + Enter in password field
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let key_file = key_file.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let refresh_recents = refresh_recents.clone();
        let toast_overlay = toast_overlay.clone();
        let last_activity = last_activity.clone();
        unlock_btn.connect_clicked(move |_| {
            let path = pending_path.borrow().clone();
            if path.is_empty() {
                show_error(&window, crate::i18n::tr("Unlock"), crate::i18n::tr("Open a vault first"));
                return;
            }
            let password = pwd_entry.text().to_string();
            let create = pending_create.get();
            let result = if create {
                db::create_with_options(std::path::PathBuf::from(&path), password, true)
            } else {
                let keyfile = key_file.borrow().clone();
                // Unlocking must not resurrect a vault the user chose to keep
                // out of the recents list.
                let remember = !crate::core::config::load()
                    .hidden_recent_databases
                    .contains(&path);
                db::open_with_options(
                    std::path::PathBuf::from(&path),
                    password,
                    keyfile,
                    remember,
                )
            };
            match result {
                Ok(()) => {
                    pending_create.set(false);
                    set_unlock_mode(false);
                    title_label.set_text(&database_name(&path));
                    view_stack.set_visible_child_name("main");
                    *last_activity.borrow_mut() = std::time::Instant::now();
                    pwd_entry.set_text("");
                    pwd_entry.set_visibility(false);
                    reveal_btn.set_icon_name("view-reveal-symbolic");
                    refresh_groups();
                    refresh_entries();
                    refresh_recents();
                    if create {
                        toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Database created")));
                    }
                    if let Some(notice) = db::readonly_message() {
                        toast_overlay.add_toast(adw::Toast::new(&notice));
                    }
                    hide_after_unlock(&window);
                }
                Err(e) => {
                    let heading = if create {
                        crate::i18n::tr("Unable to create database")
                    } else {
                        crate::i18n::tr("Unable to unlock vault")
                    };
                    show_error(&window, heading, &e);
                    pwd_entry.set_text("");
                }
            }
        });
    }
    {
        let unlock_btn = unlock_btn.clone();
        pwd_entry.connect_activate(move |_| unlock_btn.emit_clicked());
    }

    // The Secret Service bridge can unlock the database over IPC (for example
    // via org.gnome.keyring.InternalUnsupportedGuiltRiddenInterface). Poll for
    // that event so the window catches up with the new state.
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        let pending_path = pending_path.clone();
        let title_label = title_label.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let refresh_recents = refresh_recents.clone();
        let toast_overlay = toast_overlay.clone();
        let last_activity = last_activity.clone();
        let ui_lock_ui = ui_lock_ui.clone();
        glib::timeout_add_seconds_local(1, move || {
            if db::take_open_event() && db::is_open() {
                if let Some(path) = db::path() {
                    let display = path.to_string_lossy().to_string();
                    *pending_path.borrow_mut() = display.clone();
                    title_label.set_text(&database_name(&display));
                }
                view_stack.set_visible_child_name("main");
                *last_activity.borrow_mut() = std::time::Instant::now();
                pwd_entry.set_text("");
                pwd_entry.set_visibility(false);
                reveal_btn.set_icon_name("view-reveal-symbolic");
                refresh_groups();
                refresh_entries();
                refresh_recents();
                if let Some(notice) = db::readonly_message() {
                    toast_overlay.add_toast(adw::Toast::new(&notice));
                }
                if db::take_background_unlock() {
                    // An unlock coming from the Secret Service/browser keeps
                    // the window locked when the UI lock is configured: the
                    // vault must not become visible just because another app
                    // asked for it.
                    let cfg = crate::core::config::load();
                    if cfg.keep_database_open && !cfg.ui_lock_hash.is_empty() {
                        ui_lock_ui();
                    } else {
                        hide_after_unlock(&window);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    // Add entry (embedded editor)
    {
        let window = window.clone();
        let show_new_editor = show_new_editor.clone();
        add_entry_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Add Entry"), crate::i18n::tr("No database is open"));
                return;
            }
            show_new_editor();
        });
    }

    // Edit entry: reload the embedded editor from the database
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        let show_editor = show_editor.clone();
        edit_entry_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Edit Entry"), crate::i18n::tr("Select an entry first"));
                return;
            };
            show_editor(entry);
        });
    }

    // Delete entry (moves to the recycle bin when the database enables it)
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let clear_editor = clear_editor.clone();
        let toast_overlay = toast_overlay.clone();
        delete_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Delete Entry"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let uuid = entry.uuid.clone();
            let title = entry.title.clone();
            let recycle = db::database_settings()
                .map(|settings| settings.recycle_bin)
                .unwrap_or(true);
            let needs_confirmation =
                !recycle || crate::core::config::load().confirm_move_to_recycle_bin;

            let window2 = window.clone();
            let refresh_groups = refresh_groups.clone();
            let refresh_entries = refresh_entries.clone();
            let clear_editor = clear_editor.clone();
            let toast_overlay = toast_overlay.clone();
            let title_for_message = title.clone();
            let perform: Rc<dyn Fn()> = Rc::new(move || {
                match db::delete_entries(&[uuid.clone()]) {
                    Ok(result) => {
                        clear_editor();
                        refresh_groups();
                        refresh_entries();
                        let message = if result.to_trash {
                            crate::i18n::tr_fmt(
                                "\"{}\" moved to the trash",
                                &[title_for_message.clone()],
                            )
                        } else {
                            crate::i18n::tr_fmt("\"{}\" deleted", &[title_for_message.clone()])
                        };
                        toast_overlay.add_toast(adw::Toast::new(&message));
                    }
                    Err(error) => show_error(&window2, crate::i18n::tr("Could not delete entry"), &error),
                }
            });

            if needs_confirmation {
                let body = if recycle {
                    crate::i18n::tr_fmt("Move \"{}\" to the trash?", &[title.clone()])
                } else {
                    crate::i18n::tr_fmt(
                        "Permanently delete \"{}\"? This action cannot be undone.",
                        &[title.clone()],
                    )
                };
                let perform = perform.clone();
                confirm(&window, crate::i18n::tr("Delete entry"), &body, move || perform());
            } else {
                perform();
            }
        });
    }

    // Copy username
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        let toast_overlay = toast_overlay.clone();
        copy_user_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Copy Username"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let cfg = crate::core::config::load();
            clipboard::copy_text(&entry.username, clip_timeout(&cfg));
            toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Username copied")));
        });
    }

    // Copy password
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        let toast_overlay = toast_overlay.clone();
        copy_pass_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Copy Password"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let cfg = crate::core::config::load();
            clipboard::copy_text(&entry.password, clip_timeout(&cfg));
            toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Password copied")));
        });
    }

    // Copy URL
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        let toast_overlay = toast_overlay.clone();
        copy_url_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Copy URL"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let cfg = crate::core::config::load();
            clipboard::copy_text(&entry.url, clip_timeout(&cfg));
            toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("URL copied")));
        });
    }

    // Open URL in browser
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        open_url_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Open URL"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let url = entry.url.trim();
            if url.is_empty() {
                show_error(&window, crate::i18n::tr("Open URL"), crate::i18n::tr("This entry has no URL"));
                return;
            }
            let url = if url.contains("://") {
                url.to_string()
            } else {
                format!("https://{url}")
            };
            let launcher = gtk4::UriLauncher::new(&url);
            launcher.launch(Some(&window), None::<&gio::Cancellable>, |_| {});
        });
    }

    // Auto-type
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        autotype_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Auto-Type"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let sequence = entry
                .autotype_sequence
                .clone()
                .unwrap_or_else(|| "{USERNAME}{TAB}{PASSWORD}{ENTER}".to_string());
            let expanded = expand_sequence(&sequence, &entry);
            window.minimize();
            glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
                if let Err(e) = crate::autotype::type_sequence(&expanded) {
                    eprintln!("auto-type failed: {e}");
                }
                glib::ControlFlow::Break
            });
        });
    }

    // Database settings
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        settings_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Database Settings"), crate::i18n::tr("No database is open"));
                return;
            }
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "db-settings"));
            let page = crate::gui::database_settings::build(&window, on_close);
            show_embedded_page(
                &view_stack,
                "db-settings",
                crate::i18n::tr("Database Settings"),
                &page,
            );
        });
    }

    // Statistics
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        stats_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(
                    &window,
                    crate::i18n::tr("Database Statistics"),
                    crate::i18n::tr("No databases are open."),
                );
                return;
            }
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "db-statistics"));
            let page = crate::gui::statistics::build(&window, on_close);
            show_embedded_page(
                &view_stack,
                "db-statistics",
                crate::i18n::tr("Database Statistics"),
                &page,
            );
        });
    }

    // Password generator
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        gen_btn.connect_clicked(move |_| {
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "password-generator"));
            let page = crate::gui::generator::build(&window, on_close);
            show_embedded_page(
                &view_stack,
                "password-generator",
                crate::i18n::tr("Password generator"),
                &page,
            );
        });
    }

    // Preferences
    {
        let window = window.clone();
        let view_stack = view_stack.clone();
        pref_btn.connect_clicked(move |_| {
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "app-settings"));
            let page = crate::gui::preferences::build(&window, on_close);
            show_embedded_page(
                &view_stack,
                "app-settings",
                crate::i18n::tr("Application Settings"),
                &page,
            );
        });
    }

    // Attachments
    {
        let window = window.clone();
        let selected_entry = selected_entry.clone();
        attachments_btn.connect_clicked(move |_| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&window, crate::i18n::tr("Attachments"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let names = db::list_attachments(&entry.uuid);
            let dialog = adw::AlertDialog::builder()
                .heading(crate::i18n::tr_fmt("Attachments - {}", &[entry.title.clone()]))
                .build();
            let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            content.set_margin_top(12);
            content.set_margin_bottom(12);
            content.set_margin_start(12);
            content.set_margin_end(12);
            if names.is_empty() {
                content.append(&gtk4::Label::new(Some(crate::i18n::tr("No attachments"))));
            }
            for name in &names {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let label = gtk4::Label::new(Some(name));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                let save_btn = gtk4::Button::with_label(crate::i18n::tr("Save"));
                let uuid = entry.uuid.clone();
                let name2 = name.clone();
                let window2 = window.clone();
                save_btn.connect_clicked(move |_| {
                    let uuid = uuid.clone();
                    let name3 = name2.clone();
                    let name_for_dialog = name2.clone();
                    let window3 = window2.clone();
                    let parent = window2.clone();
                    save_file(&parent, crate::i18n::tr("Save Attachment"), &name_for_dialog, move |path| {
                        if let Err(e) = db::save_attachment(
                            &uuid,
                            &name3,
                            path.to_string_lossy().as_ref(),
                        ) {
                            show_error(&window3, crate::i18n::tr("Could not save attachment"), &e);
                        }
                    });
                });
                row.append(&label);
                row.append(&save_btn);
                content.append(&row);
            }
            let add_btn = gtk4::Button::with_label(crate::i18n::tr("Add File..."));
            let uuid = entry.uuid.clone();
            let window2 = window.clone();
            add_btn.connect_clicked(move |_| {
                let uuid = uuid.clone();
                let window3 = window2.clone();
                let parent = window2.clone();
                open_file(&parent, crate::i18n::tr("Attach File"), move |path| {
                    match db::attach_file(&uuid, path.to_string_lossy().as_ref()) {
                        Ok(()) => {}
                        Err(e) => show_error(&window3, crate::i18n::tr("Could not add attachment"), &e),
                    }
                });
            });
            content.append(&add_btn);
            dialog.set_extra_child(Some(&content));
            dialog.add_response("close", crate::i18n::tr("Close"));
            dialog.set_close_response("close");
            dialog.present(Some(&window));
        });
    }

    // Share group (KeeShare)
    {
        let window = window.clone();
        let selected_group = selected_group.clone();
        share_group_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Share Group"), crate::i18n::tr("No database is open"));
                return;
            }
            let group = selected_group.borrow().clone();
            if group.is_empty() {
                show_error(&window, crate::i18n::tr("Share Group"), crate::i18n::tr("Select a group first"));
                return;
            }
            let window2 = window.clone();
            let group2 = group.clone();
            let parent = window.clone();
            save_file(&parent, crate::i18n::tr("Export Group"), "shared.kdbx", move |path| {
                let group = group2.clone();
                let window3 = window2.clone();
                let password_parent = window2.clone();
                ask_password(&password_parent, crate::i18n::tr("Share Group"), crate::i18n::tr("Password for shared database"), move |password| {
                    if let Err(e) = db::share_group(&group, path.to_string_lossy().as_ref(), &password) {
                        show_error(&window3, crate::i18n::tr("Could not export group"), &e);
                    }
                });
            });
        });
    }

    // -----------------------------------------------------------------
    // Import / export
    // -----------------------------------------------------------------

    let import_after: Rc<dyn Fn(Vec<db::EntryInfo>)> = {
        let selected_group = selected_group.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        Rc::new(move |entries| {
            let fallback = selected_group.borrow().clone();
            let mut count = 0;
            for info in entries {
                let grp = if info.group.is_empty() {
                    fallback.clone()
                } else {
                    info.group.clone()
                };
                if db::add_entry(info, &grp).is_ok() {
                    count += 1;
                }
            }
            let _ = db::save();
            refresh_groups();
            refresh_entries();
            toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                "Imported {} entries",
                &[count.to_string()],
            )));
        })
    };

    // Import CSV
    {
        let window = window.clone();
        let after = import_after.clone();
        import_csv_btn.connect_clicked(move |_| {
            let window2 = window.clone();
            let after = after.clone();
            let parent = window.clone();
            open_file(&parent, crate::i18n::tr("Import CSV"), move |path| {
                match crate::format::csv::import_csv(path.to_string_lossy().as_ref()) {
                    Ok(entries) => after(entries),
                    Err(e) => show_error(&window2, crate::i18n::tr("Import CSV"), &e),
                }
            });
        });
    }

    // Import Bitwarden JSON
    {
        let window = window.clone();
        let after = import_after.clone();
        import_bw_btn.connect_clicked(move |_| {
            let window2 = window.clone();
            let after = after.clone();
            let parent = window.clone();
            open_file(&parent, crate::i18n::tr("Import Bitwarden JSON"), move |path| {
                match crate::format::bitwarden::import_bitwarden_json(path.to_string_lossy().as_ref()) {
                    Ok(entries) => after(entries),
                    Err(e) => show_error(&window2, crate::i18n::tr("Import Bitwarden"), &e),
                }
            });
        });
    }

    // Import KeePass1
    {
        let window = window.clone();
        let after = import_after.clone();
        import_kp1_btn.connect_clicked(move |_| {
            let window2 = window.clone();
            let after = after.clone();
            let parent = window.clone();
            open_file(&parent, crate::i18n::tr("Import KeePass1 KDB"), move |path| {
                let window3 = window2.clone();
                let after = after.clone();
                let password_parent = window2.clone();
                ask_password(&password_parent, crate::i18n::tr("Import KeePass1"), crate::i18n::tr("Database password"), move |password| {
                    match crate::format::keepass1::import_keepass1(
                        path.to_string_lossy().as_ref(),
                        &password,
                    ) {
                        Ok(entries) => after(entries),
                        Err(e) => show_error(&window3, crate::i18n::tr("Import KeePass1"), &e),
                    }
                });
            });
        });
    }

    // Import 1Password CSV
    {
        let window = window.clone();
        let after = import_after.clone();
        import_1p_btn.connect_clicked(move |_| {
            let window2 = window.clone();
            let after = after.clone();
            let parent = window.clone();
            open_file(&parent, crate::i18n::tr("Import 1Password CSV"), move |path| {
                match crate::format::onepassword::import_1password_csv(path.to_string_lossy().as_ref()) {
                    Ok(entries) => after(entries),
                    Err(e) => show_error(&window2, crate::i18n::tr("Import 1Password"), &e),
                }
            });
        });
    }

    // Import OPVault
    {
        let window = window.clone();
        let after = import_after.clone();
        import_opv_btn.connect_clicked(move |_| {
            let window2 = window.clone();
            let after = after.clone();
            let parent = window.clone();
            select_folder(&parent, crate::i18n::tr("Import OPVault folder"), move |path| {
                match crate::format::opvault::import_opvault(path.to_string_lossy().as_ref()) {
                    Ok(entries) => after(entries),
                    Err(e) => show_error(&window2, crate::i18n::tr("Import OPVault"), &e),
                }
            });
        });
    }

    // Export CSV
    {
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        export_csv_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Export CSV"), crate::i18n::tr("No database is open"));
                return;
            }
            let window2 = window.clone();
            let toast_overlay = toast_overlay.clone();
            let parent = window.clone();
            save_file(&parent, crate::i18n::tr("Export CSV"), "keepassgtk.csv", move |path| {
                let entries = db::all_entries();
                match crate::format::csv::export_csv(path.to_string_lossy().as_ref(), &entries) {
                    Ok(()) => toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("CSV exported"))),
                    Err(e) => show_error(&window2, crate::i18n::tr("Export CSV"), &e),
                }
            });
        });
    }

    // Export HTML
    {
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        export_html_btn.connect_clicked(move |_| {
            if !db::is_open() {
                show_error(&window, crate::i18n::tr("Export HTML"), crate::i18n::tr("No database is open"));
                return;
            }
            let window2 = window.clone();
            let toast_overlay = toast_overlay.clone();
            let parent = window.clone();
            save_file(&parent, crate::i18n::tr("Export HTML"), "keepassgtk.html", move |path| {
                let entries = db::all_entries();
                match crate::format::html::export_html(
                    path.to_string_lossy().as_ref(),
                    "KeepassGTK Export",
                    &entries,
                ) {
                    Ok(()) => toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("HTML exported"))),
                    Err(e) => show_error(&window2, crate::i18n::tr("Export HTML"), &e),
                }
            });
        });
    }

    // -----------------------------------------------------------------
    // Inactivity auto-lock
    // -----------------------------------------------------------------
    {
        let last_activity = last_activity.clone();
        let full_lock_ui = full_lock_ui.clone();
        let ui_lock_ui = ui_lock_ui.clone();
        let view_stack = view_stack.clone();
        glib::timeout_add_seconds_local(30, move || {
            let cfg = crate::core::config::load();
            if !db::is_open() {
                return glib::ControlFlow::Continue;
            }
            let elapsed = last_activity.borrow().elapsed().as_secs();
            // The explicit "lock after inactivity" option drops the vault
            // entirely, as before.
            if cfg.lock_on_inactivity
                && cfg.lock_timeout_seconds > 0
                && elapsed >= cfg.lock_timeout_seconds
            {
                full_lock_ui();
                return glib::ControlFlow::Continue;
            }
            // The UI lock option only hides the interface; the vault stays
            // decrypted for the browser extension and Secret Service.
            let on_lock_page = matches!(
                view_stack.visible_child_name().as_deref(),
                Some("ui_lock") | Some("unlock") | Some("welcome")
            );
            if cfg.ui_lock_on_idle
                && cfg.ui_lock_idle_seconds > 0
                && cfg.keep_database_open
                && !cfg.ui_lock_hash.is_empty()
                && !on_lock_page
                && elapsed >= cfg.ui_lock_idle_seconds
            {
                ui_lock_ui();
            }
            glib::ControlFlow::Continue
        });
    }

    // Track user activity
    let motion = gtk4::EventControllerMotion::new();
    {
        let last_activity = last_activity.clone();
        motion.connect_motion(move |_, _, _| {
            *last_activity.borrow_mut() = std::time::Instant::now();
        });
    }
    let keyc = gtk4::EventControllerKey::new();
    {
        let last_activity = last_activity.clone();
        keyc.connect_key_pressed(move |_, _, _, _| {
            *last_activity.borrow_mut() = std::time::Instant::now();
            glib::Propagation::Proceed
        });
    }
    window.add_controller(motion);
    window.add_controller(keyc);

    // -----------------------------------------------------------------
    // Background mode, Quick Settings and system tray
    // -----------------------------------------------------------------

    // "Unlock" from Quick Settings cannot type the master password, so it
    // brings the window forward on the unlock page.
    let unlock_ui: Rc<dyn Fn()> = {
        let show_window = show_window.clone();
        let view_stack = view_stack.clone();
        let pwd_entry = pwd_entry.clone();
        Rc::new(move || {
            show_window();
            if !db::is_open() {
                let cfg = crate::core::config::load();
                if cfg.last_database.is_empty() {
                    view_stack.set_visible_child_name("welcome");
                } else {
                    view_stack.set_visible_child_name("unlock");
                    pwd_entry.grab_focus();
                }
            }
        })
    };

    {
        let quitting = quitting.clone();
        let lock_ui_on_hide = lock_ui_on_hide.clone();
        window.connect_close_request(move |win| {
            // Closing the window keeps the app running whenever the user has a
            // way to bring it back: background mode, a tray icon, or the GNOME
            // Shell status-area extension. `quit_app` sets `quitting` so the
            // Quit actions still terminate the process.
            if !quitting.get() && background_available(&crate::core::config::load()) {
                lock_ui_on_hide();
                win.set_visible(false);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }

    // Kept for the sandwich menu, whose "recent databases" entry has to lock
    // the current vault before asking for the new password.
    let lock_ui_menu = lock_ui.clone();

    crate::gui::quick::init(Rc::new(crate::gui::quick::Actions {
        show: show_window.clone(),
        lock: lock_ui.clone(),
        unlock: unlock_ui,
        quit: quit_app.clone(),
    }));

    crate::gui::tray::init(Rc::new(crate::gui::tray::Actions {
        toggle: toggle_window,
        lock: lock_ui,
        quit: quit_app,
    }));

    // -----------------------------------------------------------------
    // Passkey confirmation prompts
    // -----------------------------------------------------------------
    //
    // The browser protocol runs on its own thread. Pick up pending requests
    // here, on the GTK main thread, and show a modal confirmation dialog.
    {
        let window = window.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
            if let Some(prompt) = crate::passkeys::take_prompt() {
                crate::gui::passkey_prompt::show(&window, prompt);
            }
            glib::ControlFlow::Continue
        });
    }

    
    // -----------------------------------------------------------------
    // Sandwich menu: cascading replacement for KeePassXC's menu bar.
    // -----------------------------------------------------------------

    // --- Actions -----------------------------------------------------
    bind_button(&window, "new_database", &new_btn);
    bind_button(&window, "open_database", &open_btn);
    bind_button(&window, "save_database", &save_btn);
    bind_button(&window, "lock_database", &lock_btn);
    {
        let full_lock_ui = full_lock_ui.clone();
        add_action(&window, "lock_all_databases", move || full_lock_ui());
    }
    {
        let full_lock_ui = full_lock_ui.clone();
        add_action(&window, "close_database", move || full_lock_ui());
    }
    bind_button(&window, "entry_new", &add_entry_btn);
    bind_button(&window, "entry_edit", &edit_entry_btn);
    bind_button(&window, "entry_delete", &delete_btn);
    bind_button(&window, "entry_copy_username", &copy_user_btn);
    bind_button(&window, "entry_copy_password", &copy_pass_btn);
    bind_button(&window, "entry_copy_url", &copy_url_btn);
    bind_button(&window, "open_url", &open_url_btn);
    bind_button(&window, "group_new", &add_group_btn);
    bind_button(&window, "import_csv", &import_csv_btn);
    bind_button(&window, "import_bitwarden", &import_bw_btn);
    bind_button(&window, "import_keepass1", &import_kp1_btn);
    bind_button(&window, "import_1password", &import_1p_btn);
    bind_button(&window, "import_opvault", &import_opv_btn);
    bind_button(&window, "export_csv", &export_csv_btn);
    bind_button(&window, "export_html", &export_html_btn);
    bind_button(&window, "generator", &gen_btn);
    bind_button(&window, "preferences", &pref_btn);

    {
        let win = window.clone();
        add_action(&window, "quit", move || {
            if let Some(app) = win.application() {
                app.quit();
            }
        });
    }

    // Save as: flush pending changes and copy the vault to a chosen path.
    {
        let win = window.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "save_database_as", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Save as"), crate::i18n::tr("No databases are open"));
                return;
            }
            let initial = db::path()
                .and_then(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
                .unwrap_or_else(|| "database.kdbx".to_string());
            let parent = win.clone();
            let window2 = win.clone();
            let toast = toast_overlay.clone();
            save_file(&parent, crate::i18n::tr("Save Database As"), &initial, move |path| {
                match db::save_copy(&path.to_string_lossy()) {
                    Ok(()) => toast.add_toast(adw::Toast::new(crate::i18n::tr("Database saved"))),
                    Err(error) => show_error(&window2, crate::i18n::tr("Save as"), &error),
                }
            });
        });
    }

    // Backup: copy the vault next to itself using the configured template.
    {
        let win = window.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "save_backup", move || {
            let Some(path) = db::path() else {
                show_error(&win, crate::i18n::tr("Backup"), crate::i18n::tr("No databases are open"));
                return;
            };
            let cfg = crate::core::config::load();
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "database.kdbx".to_string());
            let mut template = cfg.backup_destination.clone();
            if template.trim().is_empty() {
                template = "{DB_FILENAME}.old.kdbx".to_string();
            }
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
            let name = template
                .replace("{DB_FILENAME}", &file_name)
                .replace("{TIME}", &stamp);
            let destination = if std::path::Path::new(&name).is_absolute() {
                std::path::PathBuf::from(&name)
            } else {
                path.parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(&name)
            };
            match db::save_copy(&destination.to_string_lossy()) {
                Ok(()) => toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                    "Backup created: {}",
                    &[destination.display().to_string()],
                ))),
                Err(error) => show_error(&win, crate::i18n::tr("Backup"), &error),
            }
        });
    }

    // Merge another KDBX into the open one.
    {
        let win = window.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "merge_database", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Merge"), crate::i18n::tr("No databases are open"));
                return;
            }
            let parent = win.clone();
            let window2 = win.clone();
            let groups = refresh_groups.clone();
            let entries = refresh_entries.clone();
            let toast = toast_overlay.clone();
            open_file(&parent, crate::i18n::tr("Merge from Database"), move |path| {
                let window3 = window2.clone();
                let groups2 = groups.clone();
                let entries2 = entries.clone();
                let toast2 = toast.clone();
                let path2 = path.clone();
                let display = path.to_string_lossy().to_string();
                ask_password(
                    &window2,
                    crate::i18n::tr("Merge Database"),
                    &display,
                    move |password| match db::merge_database(path2.clone(), password) {
                        Ok(count) => {
                            groups2();
                            entries2();
                            toast2.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                                "{} entry/entries merged",
                                &[count.to_string()],
                            )));
                        }
                        Err(error) => show_error(&window3, crate::i18n::tr("Merge"), &error),
                    },
                );
            });
        });
    }

    // Embedded database pages.
    {
        let win = window.clone();
        let stack = view_stack.clone();
        add_action(&window, "database_settings", move || {
            if !db::is_open() {
                show_error(
                    &win,
                    crate::i18n::tr("Database Settings"),
                    crate::i18n::tr("No databases are open"),
                );
                return;
            }
            let close = stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close, "db-settings"));
            let page = crate::gui::database_settings::build(&win, on_close);
            show_embedded_page(
                &stack,
                "db-settings",
                crate::i18n::tr("Database Settings"),
                &page,
            );
        });
    }
    {
        let win = window.clone();
        let stack = view_stack.clone();
        add_action(&window, "database_security", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Security"), crate::i18n::tr("No databases are open"));
                return;
            }
            let close = stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close, "db-settings"));
            let page = crate::gui::database_settings::build_at(&win, on_close, "security");
            show_embedded_page(
                &stack,
                "db-settings",
                crate::i18n::tr("Database Security"),
                &page,
            );
        });
    }
    {
        let win = window.clone();
        let stack = view_stack.clone();
        add_action(&window, "database_reports", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Reports"), crate::i18n::tr("No databases are open"));
                return;
            }
            let close = stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close, "db-statistics"));
            let page = crate::gui::statistics::build_at(&win, on_close, "statistics");
            show_embedded_page(
                &stack,
                "db-statistics",
                crate::i18n::tr("Database Reports"),
                &page,
            );
        });
    }
    {
        let win = window.clone();
        let stack = view_stack.clone();
        add_action(&window, "passkeys", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Passkeys"), crate::i18n::tr("No databases are open"));
                return;
            }
            let close = stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close, "db-statistics"));
            let page = crate::gui::statistics::build_at(&win, on_close, "passkeys");
            show_embedded_page(&stack, "db-statistics", crate::i18n::tr("Passkeys"), &page);
        });
    }
    {
        let win = window.clone();
        let stack = view_stack.clone();
        add_action(&window, "import_passkey", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Import Passkey"), crate::i18n::tr("No databases are open"));
                return;
            }
            let close = stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close, "db-statistics"));
            let page = crate::gui::statistics::build_at(&win, on_close, "passkeys");
            show_embedded_page(&stack, "db-statistics", crate::i18n::tr("Passkeys"), &page);
        });
    }
    {
        let win = window.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "export_xml", move || {
            let _ = &toast_overlay;
            show_info(
                &win,
                crate::i18n::tr("Export XML"),
                crate::i18n::tr("KeePassXC XML export is not yet available in this release."),
            );
        });
    }

    // Entry actions that are not simple toolbar buttons.
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "entry_expire", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("Expire Entry"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let new_state = !entry.expires;
            match db::set_entry_expired(&entry.uuid, new_state) {
                Ok(()) => {
                    refresh_entries();
                    toast_overlay.add_toast(adw::Toast::new(if new_state {
                        crate::i18n::tr("Entry marked as expired")
                    } else {
                        crate::i18n::tr("Expiration removed")
                    }));
                }
                Err(error) => show_error(&win, crate::i18n::tr("Expire Entry"), &error),
            }
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let pending_select = pending_select.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "entry_clone", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("Clone Entry"), crate::i18n::tr("Select an entry first"));
                return;
            };
            match db::clone_entry(&entry.uuid) {
                Ok(uuid) => {
                    *pending_select.borrow_mut() = Some(uuid);
                    refresh_entries();
                    toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Entry cloned")));
                }
                Err(error) => show_error(&win, crate::i18n::tr("Clone Entry"), &error),
            }
        });
    }
    {
        let selected_entry = selected_entry.clone();
        add_string_action(&window, "entry_copy_attribute", move |attribute| {
            let Some(entry) = selected_entry.borrow().clone() else { return; };
            let text = match attribute {
                "title" => entry.title,
                "notes" => entry.notes,
                "username" => entry.username,
                "password" => entry.password,
                "url" => entry.url,
                _ => return,
            };
            let cfg = crate::core::config::load();
            clipboard::copy_text(&text, clip_timeout(&cfg));
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let toast_overlay = toast_overlay.clone();
        let refresh_entries = refresh_entries.clone();
        add_action(&window, "totp_copy", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("Select an entry first"));
                return;
            };
            match db::totp_for_uuid(&entry.uuid) {
                Some(code) => {
                    let cfg = crate::core::config::load();
                    clipboard::copy_text(&code, clip_timeout(&cfg));
                    toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("TOTP copied")));
                }
                // KeePassXC opens the setup dialog when the entry has no token.
                None => crate::gui::totp::show_setup(
                    &win,
                    &entry.uuid,
                    &entry.title,
                    refresh_entries.clone(),
                ),
            }
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "totp_copy_both", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("Select an entry first"));
                return;
            };
            match db::totp_for_uuid(&entry.uuid) {
                Some(code) => {
                    let cfg = crate::core::config::load();
                    // KeePassXC concatenates both without a separator.
                    clipboard::copy_text(&format!("{}{}", entry.password, code), clip_timeout(&cfg));
                    toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Password and TOTP copied")));
                }
                None => show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("This entry does not have TOTP")),
            }
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let refresh_entries = refresh_entries.clone();
        add_action(&window, "totp_show", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("Select an entry first"));
                return;
            };
            crate::gui::totp::show_entry_or_setup(&win, &entry, refresh_entries.clone());
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        add_action(&window, "totp_qr", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("Select an entry first"));
                return;
            };
            match db::totp_config_for_uuid(&entry.uuid) {
                Some(config) => crate::gui::totp::show_qr(
                    &win,
                    &entry.title,
                    &config.to_uri(&entry.title, &entry.username),
                    config.is_custom(),
                ),
                None => show_error(
                    &win,
                    crate::i18n::tr("TOTP"),
                    crate::i18n::tr("This entry does not have TOTP"),
                ),
            }
        });
    }
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let refresh_entries = refresh_entries.clone();
        add_action(&window, "totp_configure", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("TOTP"), crate::i18n::tr("Select an entry first"));
                return;
            };
            crate::gui::totp::show_setup(&win, &entry.uuid, &entry.title, refresh_entries.clone());
        });
    }
    {
        let win = window.clone();
        let view_stack = view_stack.clone();
        add_action(&window, "totp_all", move || {
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "totp-overview"));
            let page = crate::gui::totp::build(&win, on_close);
            show_embedded_page(
                &view_stack,
                "totp-overview",
                crate::i18n::tr("TOTP"),
                &page,
            );
        });
    }
    {
        let win = window.clone();
        let selected_group = selected_group.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        let view_stack = view_stack.clone();
        add_action(&window, "import_totp", move || {
            let win2 = win.clone();
            let selected_group = selected_group.clone();
            let refresh_entries = refresh_entries.clone();
            let toast_overlay = toast_overlay.clone();
            let view_stack = view_stack.clone();
            choose_file(
                &win,
                crate::i18n::tr("Import TOTP"),
                gtk4::FileChooserAction::Open,
                crate::i18n::tr("Import"),
                None,
                move |path| {
                    let tokens = match crate::format::totp::import_file(&path) {
                        Ok(tokens) => tokens,
                        Err(error) => {
                            show_error(&win2, crate::i18n::tr("Import TOTP"), &error);
                            return;
                        }
                    };
                    let fallback = selected_group.borrow().clone();
                    // The import can be started from the TOTP page itself, so
                    // that page has to be rebuilt with the new tokens.
                    let refresh: Rc<dyn Fn()> = {
                        let refresh_entries = refresh_entries.clone();
                        let win = win2.clone();
                        let view_stack = view_stack.clone();
                        Rc::new(move || {
                            refresh_entries();
                            if view_stack.child_by_name("totp-overview").is_some() {
                                let close_stack = view_stack.clone();
                                let on_close: Rc<dyn Fn()> = Rc::new(move || {
                                    close_embedded_page(&close_stack, "totp-overview")
                                });
                                let page = crate::gui::totp::build(&win, on_close);
                                show_embedded_page(
                                    &view_stack,
                                    "totp-overview",
                                    crate::i18n::tr("TOTP"),
                                    &page,
                                );
                            }
                        })
                    };
                    crate::gui::totp_import::show(
                        &win2,
                        tokens,
                        fallback,
                        refresh,
                        toast_overlay.clone(),
                    );
                },
            );
        });
    }
    for (action, format) in [
        ("export_totp_json", crate::gui::totp::ExportFormat::AegisJson),
        ("export_totp_html", crate::gui::totp::ExportFormat::AegisHtml),
        ("export_totp_text", crate::gui::totp::ExportFormat::PlainText),
        (
            "export_totp_google",
            crate::gui::totp::ExportFormat::GoogleAuthenticator,
        ),
    ] {
        let win = window.clone();
        add_action(&window, action, move || {
            crate::gui::totp::export(&win, format);
        });
    }

    // Tags (passkey / favorite) toggle on the selected entry.
    {
        let selected_entry = selected_entry.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        add_string_action(&window, "entry_tag", move |tag| {
            let Some(entry) = selected_entry.borrow().clone() else { return; };
            let was_set = if tag.eq_ignore_ascii_case("Favorite") {
                entry.favorite
            } else {
                entry.passkey
            };
            if db::set_entry_tag(&entry.uuid, tag, !was_set).is_ok() {
                refresh_entries();
                toast_overlay.add_toast(adw::Toast::new(if was_set {
                    crate::i18n::tr("Tag removed")
                } else {
                    crate::i18n::tr("Tag added")
                }));
            }
        });
    }

    // Auto-type with an explicit sequence from the menu.
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        add_string_action(&window, "autotype_sequence", move |sequence| {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("Auto-Type"), crate::i18n::tr("Select an entry first"));
                return;
            };
            let expanded = expand_sequence(sequence, &entry);
            win.minimize();
            glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
                if let Err(error) = crate::autotype::type_sequence(&expanded) {
                    eprintln!("auto-type failed: {error}");
                }
                glib::ControlFlow::Break
            });
        });
    }

    // Single entry favicon.
    {
        let win = window.clone();
        let selected_entry = selected_entry.clone();
        let refresh_entries = refresh_entries.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "download_favicon", move || {
            let Some(entry) = selected_entry.borrow().clone() else {
                show_error(&win, crate::i18n::tr("Download Favicon"), crate::i18n::tr("Select an entry first"));
                return;
            };
            if entry.url.trim().is_empty() {
                show_error(&win, crate::i18n::tr("Download Favicon"), crate::i18n::tr("This entry has no URL"));
                return;
            }
            match crate::gui::entry_editor::download_favicon(&entry.url) {
                Some(data) => match db::set_entry_custom_icon(&entry.uuid, data) {
                    Ok(()) => {
                        refresh_entries();
                        toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Favicon updated")));
                    }
                    Err(error) => show_error(&win, crate::i18n::tr("Download Favicon"), &error),
                },
                None => show_error(
                    &win,
                    crate::i18n::tr("Download Favicon"),
                    crate::i18n::tr("Unable to download favicon from this site"),
                ),
            }
        });
    }

    // Batch favicon download: an embedded page lists every URL and fills in
    // the favicon as soon as it is found. The downloads run on a background
    // thread, so the list stays scrollable during the whole process.
    {
        let win = window.clone();
        let view_stack = view_stack.clone();
        let refresh_entries = refresh_entries.clone();
        let refresh_groups = refresh_groups.clone();
        let toast_overlay = toast_overlay.clone();
        add_action(&window, "download_all_favicons", move || {
            if !db::is_open() {
                show_error(&win, crate::i18n::tr("Download All Favicons"), crate::i18n::tr("No databases are open"));
                return;
            }
            let queue: Vec<db::EntryInfo> = db::all_entries()
                .into_iter()
                .filter(|entry| !entry.url.trim().is_empty() && entry.custom_icon_uuid.is_none())
                .collect();
            if queue.is_empty() {
                toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("No entries pending favicon")));
                return;
            }
            let close_stack = view_stack.clone();
            let on_close: Rc<dyn Fn()> =
                Rc::new(move || close_embedded_page(&close_stack, "download-all-favicons"));
            let page = crate::gui::favicon::build(
                queue,
                refresh_entries.clone(),
                refresh_groups.clone(),
                on_close,
            );
            show_embedded_page(
                &view_stack,
                "download-all-favicons",
                crate::i18n::tr("Download All Favicons"),
                &page,
            );
        });
    }

    // Group actions operate on the group selected in the sidebar.
    {
        let win = window.clone();
        let selected_group = selected_group.clone();
        let edit_group_action = edit_group_action.clone();
        add_action(&window, "group_edit", move || {
            let path = selected_group.borrow().clone();
            if path.is_empty() || path == "(all)" {
                show_error(&win, crate::i18n::tr("Rename Group"), crate::i18n::tr("Select a group first"));
                return;
            }
            if let Some(action) = edit_group_action.borrow().as_ref() {
                action(path);
            }
        });
    }
    {
        let win = window.clone();
        let selected_group = selected_group.clone();
        let refresh_groups = refresh_groups.clone();
        let refresh_entries = refresh_entries.clone();
        add_action(&window, "group_delete", move || {
            let path = selected_group.borrow().clone();
            if path.is_empty() || path == "(all)" {
                show_error(&win, crate::i18n::tr("Delete Group"), crate::i18n::tr("Select a group first"));
                return;
            }
            let parent = win.clone();
            let window2 = win.clone();
            let groups = refresh_groups.clone();
            let entries = refresh_entries.clone();
            let selected_group = selected_group.clone();
            let path2 = path.clone();
            confirm(
                &parent,
                crate::i18n::tr("Delete Group"),
                crate::i18n::tr("The group and all entries within it will be deleted."),
                move || match db::delete_group(&path2) {
                    Ok(()) => {
                        *selected_group.borrow_mut() = String::new();
                        groups();
                        entries();
                    }
                    Err(error) => show_error(&window2, crate::i18n::tr("Delete Group"), &error),
                },
            );
        });
    }
    {
        let groups = refresh_groups.clone();
        let entries = refresh_entries.clone();
        let sort_descending = sort_descending.clone();
        add_action(&window, "sort_ascending", move || {
            sort_descending.set(false);
            groups();
            entries();
        });
    }
    {
        let groups = refresh_groups.clone();
        let entries = refresh_entries.clone();
        let sort_descending = sort_descending.clone();
        add_action(&window, "sort_descending", move || {
            sort_descending.set(true);
            groups();
            entries();
        });
    }

    // View options.
    {
        add_choice_action(&window, "theme", &crate::core::config::load().theme, move |theme| {
            let mut cfg = crate::core::config::load();
            cfg.theme = theme.to_string();
            let _ = crate::core::config::save(&cfg);
            crate::gui::preferences::apply_saved_theme();
        });
    }
    {
        let win = window.clone();
        add_action(&window, "always_on_top", move || {
            show_info(
                &win,
                crate::i18n::tr("Always on Top"),
                crate::i18n::tr("Keeping the window always on top is not supported by Wayland in this version."),
            );
        });
    }
    {
        let entries = refresh_entries.clone();
        let groups = refresh_groups.clone();
        add_toggle_action(
            &window,
            "hide_usernames",
            crate::core::config::load().hide_usernames,
            move |active| {
                let mut cfg = crate::core::config::load();
                cfg.hide_usernames = active;
                let _ = crate::core::config::save(&cfg);
                entries();
                groups();
            },
        );
    }
    {
        let entries = refresh_entries.clone();
        add_toggle_action(
            &window,
            "hide_passwords",
            crate::core::config::load().hide_passwords_in_preview,
            move |active| {
                let mut cfg = crate::core::config::load();
                cfg.hide_passwords_in_preview = active;
                let _ = crate::core::config::save(&cfg);
                entries();
            },
        );
    }

    // Help.
    {
        let win = window.clone();
        add_action(&window, "shortcuts", move || {
            show_info(
                &win,
                crate::i18n::tr("Keyboard Shortcuts"),
                crate::i18n::tr(
                    "Ctrl+N  New entry\nCtrl+O  Open database\nCtrl+S  Save\nCtrl+F  Search\nCtrl+L  Lock\nCtrl+Q  Quit",
                ),
            );
        });
    }
    {
        let win = window.clone();
        add_action(&window, "about", move || {
            let about = adw::AboutDialog::builder()
                .application_name("KeepassGTK")
                .application_icon("io.github.keepassgtk.KeepassGTK")
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("Alex Cavecchia")
                .comments(crate::i18n::tr("KeePass password manager for GNOME"))
                .website("https://github.com/alexcavecchia/KeepassGTK")
                .copyright("© 2026 Alex Cavecchia.")
                .license_type(gtk4::License::Lgpl21)
                .build();
            about.add_link(
                crate::i18n::tr("Documentation"),
                "https://github.com/alexcavecchia/KeepassGTK",
            );
            let fork_description = crate::i18n::tr(
                "KeepassGTK is a fork of KeePassXC, ported to Rust and GTK4/LibAdwaita.",
            );
            about.add_acknowledgement_section(
                Some(fork_description),
                &[crate::i18n::tr(
                    "KeePassXC creators https://keepassxc.org/team/",
                )],
            );
            about.present(Some(&win));

            // AdwAboutDialog renders acknowledgment section headings without
            // wrapping. Enable wrapping so the description uses as many lines
            // as needed to fit the window.
            fn wrap_heading(widget: &gtk4::Widget, text: &str) {
                if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
                    if label.text() == text {
                        label.set_wrap(true);
                        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                        label.set_ellipsize(gtk4::pango::EllipsizeMode::None);
                    }
                }
                let mut child = widget.first_child();
                while let Some(child_widget) = child {
                    wrap_heading(&child_widget, text);
                    child = child_widget.next_sibling();
                }
            }
            if let Some(child) = about.first_child() {
                wrap_heading(&child, fork_description);
            }
        });
    }

    // --- Menu model --------------------------------------------------
    let recent_menu = gio::Menu::new();
    let fill_recent_menu: Rc<dyn Fn()> = {
        let recent_menu = recent_menu.clone();
        Rc::new(move || {
            recent_menu.remove_all();
            let cfg = crate::core::config::load();
            let mut items = cfg.recent_databases.clone();
            if !cfg.remember_last_databases {
                items = if cfg.last_database.is_empty() {
                    Vec::new()
                } else {
                    vec![cfg.last_database.clone()]
                };
            } else if items.is_empty() && !cfg.last_database.is_empty() {
                items.push(cfg.last_database.clone());
            }
            let hidden = cfg.hidden_recent_databases.clone();
            items.retain(|path| !path.is_empty() && !hidden.contains(path));
            let limit = cfg.recent_databases_count.max(1) as usize;
            items.truncate(limit);
            if items.is_empty() {
                recent_menu.append_item(&gio::MenuItem::new(
                    Some(crate::i18n::tr("No recent database")),
                    None,
                ));
            } else {
                for path in items {
                    let name = database_name(&path);
                    recent_menu.append_item(&menu_item_target(
                        &name,
                        "win.open_recent",
                        &path,
                        "",
                    ));
                }
            }
        })
    };
    fill_recent_menu();

    // Open a recent database from the menu: return to the unlock page with the
    // chosen path, exactly like picking it in the header popover.
    {
        let lock_ui = lock_ui_menu.clone();
        let pending_path = pending_path.clone();
        let pending_create = pending_create.clone();
        let title_label = title_label.clone();
        let view_stack = view_stack.clone();
        let pwd_entry = pwd_entry.clone();
        let reveal_btn = reveal_btn.clone();
        let set_unlock_mode = set_unlock_mode.clone();
        add_string_action(&window, "open_recent", move |path| {
            if db::is_open() {
                lock_ui();
            }
            *pending_path.borrow_mut() = path.to_string();
            pending_create.set(false);
            set_unlock_mode(false);
            title_label.set_text(&database_name(path));
            pwd_entry.set_text("");
            pwd_entry.set_visibility(false);
            reveal_btn.set_icon_name("view-reveal-symbolic");
            view_stack.set_visible_child_name("unlock");
            let pwd_entry = pwd_entry.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                pwd_entry.grab_focus();
            });
        });
    }

    let database_menu = gio::Menu::new();
    {
        let file_section = gio::Menu::new();
        file_section.append_item(&menu_item(
            crate::i18n::tr("New Database"),
            "win.new_database",
            "document-new-symbolic",
        ));
        file_section.append_item(&menu_item(
            crate::i18n::tr("Open Database"),
            "win.open_database",
            "document-open-symbolic",
        ));
        file_section.append_item(&menu_submenu(
            crate::i18n::tr("Recent Databases"),
            "document-open-recent-symbolic",
            &recent_menu,
        ));
        database_menu.append_section(None, &file_section);
    }
    {
        let save_section = gio::Menu::new();
        save_section.append_item(&menu_item(
            crate::i18n::tr("Save Database"),
            "win.save_database",
            "document-save-symbolic",
        ));
        save_section.append_item(&menu_item(
            crate::i18n::tr("Save Database As"),
            "win.save_database_as",
            "document-save-as-symbolic",
        ));
        save_section.append_item(&menu_item(
            crate::i18n::tr("Save Database backup"),
            "win.save_backup",
            "document-save-symbolic",
        ));
        save_section.append_item(&menu_item(
            crate::i18n::tr("Lock Database"),
            "win.lock_database",
            "system-lock-screen-symbolic",
        ));
        save_section.append_item(&menu_item(
            crate::i18n::tr("Lock all Databases"),
            "win.lock_all_databases",
            "system-lock-screen-symbolic",
        ));
        database_menu.append_section(None, &save_section);
    }
    {
        let settings_section = gio::Menu::new();
        settings_section.append_item(&menu_item(
            crate::i18n::tr("Database Settings"),
            "win.database_settings",
            "keepassgtk-database-symbolic",
        ));
        settings_section.append_item(&menu_item(
            crate::i18n::tr("Database Security"),
            "win.database_security",
            "security-high-symbolic",
        ));
        settings_section.append_item(&menu_item(
            crate::i18n::tr("Database Reports"),
            "win.database_reports",
            "keepassgtk-statistics-symbolic",
        ));
        settings_section.append_item(&menu_item(
            crate::i18n::tr("Passkeys"),
            "win.passkeys",
            "channel-secure-symbolic",
        ));
        database_menu.append_section(None, &settings_section);
    }
    {
        let tools_section = gio::Menu::new();
        tools_section.append_item(&menu_item(
            crate::i18n::tr("Import Passkey"),
            "win.import_passkey",
            "channel-secure-symbolic",
        ));
        tools_section.append_item(&menu_item(
            crate::i18n::tr("Merge from Database"),
            "win.merge_database",
            "document-open-symbolic",
        ));
        let import_menu = gio::Menu::new();
        import_menu.append_item(&menu_item(crate::i18n::tr("CSV"), "win.import_csv", ""));
        import_menu.append_item(&menu_item(crate::i18n::tr("Bitwarden JSON"), "win.import_bitwarden", ""));
        import_menu.append_item(&menu_item(crate::i18n::tr("KeePass1 (KDB)"), "win.import_keepass1", ""));
        import_menu.append_item(&menu_item(crate::i18n::tr("1Password CSV"), "win.import_1password", ""));
        import_menu.append_item(&menu_item(crate::i18n::tr("OPVault"), "win.import_opvault", ""));
        import_menu.append_item(&menu_item(
            crate::i18n::tr("TOTP (Aegis, Google Authenticator…)"),
            "win.import_totp",
            "",
        ));
        tools_section.append_item(&menu_submenu(crate::i18n::tr("Import"), "document-open-symbolic", &import_menu));
        let export_menu = gio::Menu::new();
        export_menu.append_item(&menu_item(crate::i18n::tr("CSV file"), "win.export_csv", ""));
        export_menu.append_item(&menu_item(crate::i18n::tr("HTML file"), "win.export_html", ""));
        export_menu.append_item(&menu_item(crate::i18n::tr("XML file"), "win.export_xml", ""));
        export_menu.append_item(&menu_item(
            crate::i18n::tr("TOTP: Aegis JSON"),
            "win.export_totp_json",
            "",
        ));
        export_menu.append_item(&menu_item(
            crate::i18n::tr("TOTP: Aegis HTML"),
            "win.export_totp_html",
            "",
        ));
        export_menu.append_item(&menu_item(
            crate::i18n::tr("TOTP: plain text"),
            "win.export_totp_text",
            "",
        ));
        export_menu.append_item(&menu_item(
            crate::i18n::tr("TOTP: Google Authenticator"),
            "win.export_totp_google",
            "",
        ));
        tools_section.append_item(&menu_submenu(crate::i18n::tr("Export"), "document-save-as-symbolic", &export_menu));
        database_menu.append_section(None, &tools_section);
    }
    {
        let quit_section = gio::Menu::new();
        quit_section.append_item(&menu_item(
            crate::i18n::tr("Close Database"),
            "win.close_database",
            "window-close-symbolic",
        ));
        quit_section.append_item(&menu_item(crate::i18n::tr("Quit"), "win.quit", "application-exit-symbolic"));
        database_menu.append_section(None, &quit_section);
    }

    let entries_menu = gio::Menu::new();
    {
        let entry_section = gio::Menu::new();
        entry_section.append_item(&menu_item(
            crate::i18n::tr("New Entry"),
            "win.entry_new",
            "document-new-symbolic",
        ));
        entry_section.append_item(&menu_item(
            crate::i18n::tr("Expire Entry"),
            "win.entry_expire",
            "appointment-soon-symbolic",
        ));
        entry_section.append_item(&menu_item(
            crate::i18n::tr("Clone Entry"),
            "win.entry_clone",
            "edit-copy-symbolic",
        ));
        entry_section.append_item(&menu_item(
            crate::i18n::tr("Delete Entry"),
            "win.entry_delete",
            "edit-delete-symbolic",
        ));
        entries_menu.append_section(None, &entry_section);
    }
    {
        let copy_section = gio::Menu::new();
        copy_section.append_item(&menu_item(
            crate::i18n::tr("Copy Username"),
            "win.entry_copy_username",
            "avatar-default-symbolic",
        ));
        copy_section.append_item(&menu_item(
            crate::i18n::tr("Copy Password"),
            "win.entry_copy_password",
            "dialog-password-symbolic",
        ));
        copy_section.append_item(&menu_item(
            crate::i18n::tr("Copy URL"),
            "win.entry_copy_url",
            "web-browser-symbolic",
        ));
        let attribute_menu = gio::Menu::new();
        attribute_menu.append_item(&menu_item_target(crate::i18n::tr("Title"), "win.entry_copy_attribute", "title", ""));
        attribute_menu.append_item(&menu_item_target(crate::i18n::tr("Notes"), "win.entry_copy_attribute", "notes", ""));
        copy_section.append_item(&menu_submenu(crate::i18n::tr("Copy Attribute"), "edit-copy-symbolic", &attribute_menu));
        entries_menu.append_section(None, &copy_section);
    }
    {
        let totp_section = gio::Menu::new();
        let totp_menu = gio::Menu::new();
        totp_menu.append_item(&menu_item(crate::i18n::tr("Copy TOTP"), "win.totp_copy", "edit-copy-symbolic"));
        totp_menu.append_item(&menu_item(
            crate::i18n::tr("Copy Password and TOTP"),
            "win.totp_copy_both",
            "edit-copy-symbolic",
        ));
        totp_menu.append_item(&menu_item(crate::i18n::tr("Show TOTP"), "win.totp_show", "dialog-password-symbolic"));
        totp_menu.append_item(&menu_item(crate::i18n::tr("Show QR Code"), "win.totp_qr", "qrcode-symbolic"));
        totp_menu.append_item(&menu_item(
            crate::i18n::tr("Configure TOTP"),
            "win.totp_configure",
            "preferences-system-symbolic",
        ));
        let totp_io = gio::Menu::new();
        totp_io.append_item(&menu_item(
            crate::i18n::tr("Import TOTP"),
            "win.import_totp",
            "stock_shared-to-me-symbolic",
        ));
        let export_totp = gio::Menu::new();
        export_totp.append_item(&menu_item(
            crate::i18n::tr("Aegis JSON"),
            "win.export_totp_json",
            "",
        ));
        export_totp.append_item(&menu_item(
            crate::i18n::tr("Aegis HTML"),
            "win.export_totp_html",
            "",
        ));
        export_totp.append_item(&menu_item(
            crate::i18n::tr("Plain text (otpauth URIs)"),
            "win.export_totp_text",
            "",
        ));
        export_totp.append_item(&menu_item(
            crate::i18n::tr("Google Authenticator QR"),
            "win.export_totp_google",
            "",
        ));
        totp_io.append_item(&menu_submenu(
            crate::i18n::tr("Export TOTP"),
            "stock_shared-by-me-symbolic",
            &export_totp,
        ));
        totp_menu.append_section(None, &totp_io);
        totp_section.append_item(&menu_submenu("TOTP", "channel-secure-symbolic", &totp_menu));
        let tag_menu = gio::Menu::new();
        tag_menu.append_item(&menu_item_target(
            crate::i18n::tr("Access Key"),
            "win.entry_tag",
            "Passkey",
            "",
        ));
        tag_menu.append_item(&menu_item_target(crate::i18n::tr("Favorite"), "win.entry_tag", "Favorite", ""));
        totp_section.append_item(&menu_submenu(crate::i18n::tr("Tags"), "tag-symbolic", &tag_menu));
        let autotype_menu = gio::Menu::new();
        for sequence in [
            "{USERNAME}{TAB}{PASSWORD}{ENTER}",
            "{PASSWORD}{ENTER}",
            "{USERNAME}",
            "{USERNAME}{ENTER}",
            "{PASSWORD}",
        ] {
            autotype_menu.append_item(&menu_item_target(
                sequence,
                "win.autotype_sequence",
                sequence,
                "",
            ));
        }
        autotype_menu.append_item(&menu_item_target(
            crate::i18n::tr("TOTP"),
            "win.autotype_sequence",
            "{TOTP}{ENTER}",
            "",
        ));
        totp_section.append_item(&menu_submenu(
            crate::i18n::tr("Run Auto-Type"),
            "input-keyboard-symbolic",
            &autotype_menu,
        ));
        entries_menu.append_section(None, &totp_section);
    }
    {
        let misc_section = gio::Menu::new();
        misc_section.append_item(&menu_item(
            crate::i18n::tr("Import Passkey"),
            "win.import_passkey",
            "channel-secure-symbolic",
        ));
        misc_section.append_item(&menu_item(crate::i18n::tr("Open URL"), "win.open_url", "web-browser-symbolic"));
        misc_section.append_item(&menu_item(
            crate::i18n::tr("Download Favicon"),
            "win.download_favicon",
            "image-x-generic-symbolic",
        ));
        entries_menu.append_section(None, &misc_section);
    }

    let groups_menu = gio::Menu::new();
    {
        let group_section = gio::Menu::new();
        group_section.append_item(&menu_item(
            crate::i18n::tr("New Group"),
            "win.group_new",
            "folder-new-symbolic",
        ));
        group_section.append_item(&menu_item(
            crate::i18n::tr("Delete Group"),
            "win.group_delete",
            "edit-delete-symbolic",
        ));
        groups_menu.append_section(None, &group_section);
    }
    {
        let order_section = gio::Menu::new();
        order_section.append_item(&menu_item(
            crate::i18n::tr("Sort A-Z"),
            "win.sort_ascending",
            "view-sort-ascending-symbolic",
        ));
        order_section.append_item(&menu_item(
            crate::i18n::tr("Sort Z-A"),
            "win.sort_descending",
            "view-sort-descending-symbolic",
        ));
        groups_menu.append_section(None, &order_section);
    }

    let tools_menu = gio::Menu::new();
    {
        let tools_section = gio::Menu::new();
        tools_section.append_item(&menu_item(
            crate::i18n::tr("TOTP"),
            "win.totp_all",
            "channel-secure-symbolic",
        ));
        tools_section.append_item(&menu_item(
            crate::i18n::tr("Password Generator"),
            "win.generator",
            "keepassgtk-dice3-symbolic",
        ));
        tools_section.append_item(&menu_item(
            crate::i18n::tr("Download All Favicons"),
            "win.download_all_favicons",
            "image-x-generic-symbolic",
        ));
        tools_section.append_item(&menu_item(
            crate::i18n::tr("Settings"),
            "win.preferences",
            "preferences-system-symbolic",
        ));
        tools_menu.append_section(None, &tools_section);
    }

    let view_menu = gio::Menu::new();
    {
        let theme_menu = gio::Menu::new();
        for (label, value) in [
            (crate::i18n::tr("Same as System"), "system"),
            (crate::i18n::tr("Light"), "light"),
            (crate::i18n::tr("Dark"), "dark"),
        ] {
            theme_menu.append_item(&menu_item_target(label, "win.theme", value, ""));
        }
        let theme_section = gio::Menu::new();
        theme_section.append_item(&menu_submenu(crate::i18n::tr("Theme"), "applications-graphics-symbolic", &theme_menu));
        view_menu.append_section(None, &theme_section);

        let window_section = gio::Menu::new();
        window_section.append_item(&menu_item(
            crate::i18n::tr("Always on Top"),
            "win.always_on_top",
            "view-pin-symbolic",
        ));
        window_section.append_item(&menu_item(
            crate::i18n::tr("Hide Usernames"),
            "win.hide_usernames",
            "",
        ));
        window_section.append_item(&menu_item(
            crate::i18n::tr("Hide Passwords"),
            "win.hide_passwords",
            "",
        ));
        view_menu.append_section(None, &window_section);
    }

    let help_menu = gio::Menu::new();
    {
        let help_section = gio::Menu::new();
        help_section.append_item(&menu_item(
            crate::i18n::tr("Keyboard Shortcuts"),
            "win.shortcuts",
            "preferences-desktop-keyboard-symbolic",
        ));
        help_section.append_item(&menu_item(
            crate::i18n::tr("About"),
            "win.about",
            "help-about-symbolic",
        ));
        help_menu.append_section(None, &help_section);
    }

    let app_menu = gio::Menu::new();
    app_menu.append_submenu(Some(crate::i18n::tr("Database")), &database_menu);
    app_menu.append_submenu(Some(crate::i18n::tr("Entries")), &entries_menu);
    app_menu.append_submenu(Some(crate::i18n::tr("Groups")), &groups_menu);
    app_menu.append_submenu(Some(crate::i18n::tr("Tools")), &tools_menu);
    app_menu.append_submenu(Some(crate::i18n::tr("View")), &view_menu);
    app_menu.append_submenu(Some(crate::i18n::tr("Help")), &help_menu);
    menu_button.set_menu_model(Some(&app_menu));

    {
        let fill_recent_menu = fill_recent_menu.clone();
        menu_button.connect_active_notify(move |button| {
            if button.is_active() {
                fill_recent_menu();
            }
        });
    }

    window
}
