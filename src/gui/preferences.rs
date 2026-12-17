//! Application preferences dialog.
//!
//! Pages cover appearance, startup, file management, entry management,
//! security (including UI lock and clipboard clearing), auto-type, browser
//! integration, Secret Service, SSH agent and password quality rules. Values
//! are written to [`crate::core::config`] when the dialog is closed.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use libadwaita as adw;

use crate::core::{config, db};

type Appliers = Rc<RefCell<Vec<Box<dyn Fn(&mut config::Config)>>>>;

const PAGE_NAMES: [&str; 6] = [
    "general",
    "security",
    "browser",
    "ssh",
    "keeshare",
    "secret-service",
];

/// Builds the application settings page that replaces the main view inside
/// the application window. `on_close` returns to the main view.
pub fn build(parent: &impl IsA<gtk4::Window>, on_close: Rc<dyn Fn()>) -> gtk4::Widget {
    let cfg = config::load();
    let appliers: Appliers = Rc::new(RefCell::new(Vec::new()));
    let parent_window: gtk4::Window = parent.clone().upcast();

    let stack = gtk4::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);

    let pages: Vec<(&str, &str, gtk4::Widget)> = vec![
        (
            "preferences-other-symbolic",
            crate::i18n::tr("General"),
            general_page(&cfg, &appliers),
        ),
        (
            "security-high-symbolic",
            crate::i18n::tr("Security"),
            security_page(&cfg, &appliers, &parent_window),
        ),
        (
            "web-browser-symbolic",
            crate::i18n::tr("Browser Integration"),
            browser_page(&cfg, &appliers),
        ),
        (
            "utilities-terminal-symbolic",
            crate::i18n::tr("SSH Agent"),
            ssh_page(&cfg, &appliers),
        ),
        (
            "keepassgtk-emblem-shared-symbolic",
            "KeeShare",
            keeshare_page(&cfg, &appliers),
        ),
        (
            "channel-secure-symbolic",
            crate::i18n::tr("Integration with Secret Service"),
            secret_service_page(&cfg, &appliers, &parent_window),
        ),
    ];

    for (name, (_, _, page)) in PAGE_NAMES.iter().zip(pages.iter()) {
        // Each section owns its scrolling: the pages are taller than the
        // minimum window height, so without this the stack would propagate the
        // tallest page as the minimum height of the whole window.
        stack.add_named(&crate::gui::page::scrollable(page), Some(name));
    }

    let sidebar = build_sidebar(&stack);

    // Settings are applied as soon as they change: there is no global
    // confirmation button. The timer below compares the live widgets with the
    // last saved configuration and persists any difference.
    let baseline = Rc::new(RefCell::new(cfg.clone()));
    {
        let mut initial = baseline.borrow_mut();
        for apply in appliers.borrow().iter() {
            apply(&mut initial);
        }
    }
    // `Ok(false)` means the configuration is not valid yet (for example, the
    // lock screen is enabled without a password); `Err` means it could not be
    // written to disk.
    let save_config: Rc<dyn Fn() -> Result<bool, String>> = {
        let appliers = appliers.clone();
        let baseline = baseline.clone();
        Rc::new(move || {
            let mut new_cfg = config::load();
            for apply in appliers.borrow().iter() {
                apply(&mut new_cfg);
            }
            if new_cfg.keep_database_open && new_cfg.ui_lock_hash.is_empty() {
                return Ok(false);
            }
            if let Err(e) = config::save(&new_cfg) {
                return Err(e.to_string());
            }
            let previous = baseline.borrow().clone();
            if previous.start_with_system != new_cfg.start_with_system
                || previous.start_minimized != new_cfg.start_minimized
            {
                config::sync_autostart(&new_cfg);
            }
            if previous.theme != new_cfg.theme {
                apply_theme(&new_cfg.theme);
            }
            if previous.show_tray_icon != new_cfg.show_tray_icon
                || previous.keep_in_background != new_cfg.keep_in_background
            {
                crate::gui::tray::apply_config();
            }
            *baseline.borrow_mut() = new_cfg;
            Ok(true)
        })
    };

    let page = crate::gui::page::split(
        crate::i18n::tr("Application Settings"),
        &sidebar,
        &stack,
        on_close,
        None,
        None,
    );

    // Save once the widgets settle. The weak reference stops the timer as soon
    // as the page is removed from the window.
    {
        let appliers = appliers.clone();
        let baseline = baseline.clone();
        let save_config = save_config.clone();
        let parent_window = parent_window.clone();
        let stack_weak = stack.downgrade();
        let last_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            if stack_weak.upgrade().is_none() {
                return gtk4::glib::ControlFlow::Break;
            }
            let mut current = baseline.borrow().clone();
            for apply in appliers.borrow().iter() {
                apply(&mut current);
            }
            if current == *baseline.borrow() {
                return gtk4::glib::ControlFlow::Continue;
            }
            match save_config() {
                Ok(true) => *last_error.borrow_mut() = None,
                // Waiting for the lock-screen secret; retry on the next tick.
                Ok(false) => {}
                Err(error) => {
                    if last_error.borrow().as_deref() != Some(error.as_str()) {
                        info(
                            &parent_window,
                            crate::i18n::tr("Settings"),
                            &crate::i18n::tr_fmt("Unable to save: {}", &[error.clone()]),
                        );
                        *last_error.borrow_mut() = Some(error);
                    }
                    // Do not retry in a tight loop: wait for the next change.
                    *baseline.borrow_mut() = current;
                }
            }
            gtk4::glib::ControlFlow::Continue
        });
    }

    page
}

/// Applies the theme saved in the configuration to the default display.
pub fn apply_saved_theme() {
    let cfg = config::load();
    apply_theme(&cfg.theme);
}

fn apply_theme(theme: &str) {
    let manager = adw::StyleManager::default();
    match theme {
        "light" => manager.set_color_scheme(adw::ColorScheme::ForceLight),
        "dark" => manager.set_color_scheme(adw::ColorScheme::ForceDark),
        _ => manager.set_color_scheme(adw::ColorScheme::Default),
    }
}

// ---------------------------------------------------------------------------
// Layout helpers
// ---------------------------------------------------------------------------

fn build_sidebar(stack: &gtk4::Stack) -> gtk4::ListBox {
    let list = crate::gui::page::nav_list();

    let entries = [
        ("preferences-other-symbolic", crate::i18n::tr("General")),
        ("security-high-symbolic", crate::i18n::tr("Security")),
        ("web-browser-symbolic", crate::i18n::tr("Browser Integration")),
        ("utilities-terminal-symbolic", crate::i18n::tr("SSH Agent")),
        ("keepassgtk-emblem-shared-symbolic", "KeeShare"),
        ("channel-secure-symbolic", crate::i18n::tr("Integration with Secret Service")),
    ];

    for (index, (icon, label)) in entries.iter().enumerate() {
        list.append(&crate::gui::page::nav_row(icon, label, index));
    }

    if let Some(first) = list.row_at_index(0) {
        list.select_row(Some(&first));
    }

    let stack = stack.clone();
    list.connect_row_selected(move |_, row| {
        if let Some(row) = row {
            if let Some(name) = PAGE_NAMES.get(row.index() as usize) {
                stack.set_visible_child_name(name);
            }
        }
    });

    list
}

fn scrolled(child: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .child(child)
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .overlay_scrolling(false)
        .build()
}

fn page_box() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    b.set_margin_top(8);
    b.set_margin_bottom(24);
    b.set_margin_start(18);
    b.set_margin_end(18);
    b
}

fn section(container: &gtk4::Box, title: &str) {
    let label = gtk4::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    label.set_margin_top(18);
    label.set_margin_bottom(4);
    container.append(&label);
}

/// Check button whose label wraps. The built-in label never wraps, so a long
/// sentence would force a wide minimum size on the whole page.
fn check_box(label: &str) -> gtk4::CheckButton {
    let cb = gtk4::CheckButton::new();
    let text = gtk4::Label::new(Some(label));
    text.set_wrap(true);
    text.set_xalign(0.0);
    cb.set_child(Some(&text));
    cb.update_property(&[gtk4::accessible::Property::Label(label)]);
    cb
}

fn check(container: &gtk4::Box, label: &str, active: bool, indent: i32) -> gtk4::CheckButton {
    let cb = check_box(label);
    cb.set_active(active);
    if indent > 0 {
        cb.set_margin_start(indent);
    }
    container.append(&cb);
    cb
}

fn spin(min: f64, max: f64, step: f64, value: f64) -> gtk4::SpinButton {
    let spin = gtk4::SpinButton::with_range(min, max, step);
    spin.set_numeric(true);
    spin.set_value(value);
    spin.set_width_chars(4);
    spin
}

fn unit_label(text: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class("dim-label");
    l
}

/// Checkbox followed by a numeric field (and optional unit).
fn check_spin(
    container: &gtk4::Box,
    label: &str,
    active: bool,
    indent: i32,
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    unit: Option<&str>,
) -> (gtk4::CheckButton, gtk4::SpinButton) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if indent > 0 {
        row.set_margin_start(indent);
    }
    let cb = check_box(label);
    cb.set_active(active);
    let spin = spin(min, max, step, value);
    row.append(&cb);
    row.append(&spin);
    if let Some(unit) = unit {
        row.append(&unit_label(unit));
    }
    container.append(&row);
    (cb, spin)
}

/// Plain label followed by a numeric field (and optional unit).
fn label_spin(
    container: &gtk4::Box,
    label: &str,
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    unit: Option<&str>,
) -> gtk4::SpinButton {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name = gtk4::Label::new(Some(label));
    // Let the label give way on narrow pages instead of widening the row.
    name.set_max_width_chars(24);
    name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    row.append(&name);
    let spin = spin(min, max, step, value);
    row.append(&spin);
    if let Some(unit) = unit {
        row.append(&unit_label(unit));
    }
    container.append(&row);
    spin
}

fn form_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(1.0);
    // Allow the label column of a grid to shrink and ellipsize instead of
    // forcing its full sentence as the minimum width of the page.
    label.set_max_width_chars(30);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    label
}

fn entry_with(text: &str, width_chars: i32) -> gtk4::Entry {
    let entry = gtk4::Entry::new();
    entry.set_text(text);
    // The character count is a preferred measure: the entry is allowed to
    // shrink on narrow pages instead of forcing a wide minimum size.
    entry.set_max_width_chars(width_chars);
    entry.set_width_chars(width_chars.min(12));
    entry.set_hexpand(true);
    entry
}

fn tabbed(stack: &gtk4::Stack) -> gtk4::Widget {
    let switcher = gtk4::StackSwitcher::new();
    switcher.set_stack(Some(stack));
    switcher.set_halign(gtk4::Align::Start);
    switcher.set_margin_start(18);
    switcher.set_margin_top(10);
    switcher.set_margin_bottom(2);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.append(&switcher);
    root.append(stack);
    root.upcast()
}

// ---------------------------------------------------------------------------
// Value collectors
// ---------------------------------------------------------------------------

fn push_bool(appliers: &Appliers, w: &gtk4::CheckButton, set: fn(&mut config::Config, bool)) {
    let w = w.clone();
    appliers
        .borrow_mut()
        .push(Box::new(move |cfg: &mut config::Config| set(cfg, w.is_active())));
}

fn push_u32(appliers: &Appliers, w: &gtk4::SpinButton, set: fn(&mut config::Config, u32)) {
    let w = w.clone();
    appliers.borrow_mut().push(Box::new(move |cfg: &mut config::Config| {
        set(cfg, w.value_as_int() as u32)
    }));
}

fn push_u64(appliers: &Appliers, w: &gtk4::SpinButton, set: fn(&mut config::Config, u64)) {
    let w = w.clone();
    appliers.borrow_mut().push(Box::new(move |cfg: &mut config::Config| {
        set(cfg, w.value() as u64)
    }));
}

/// Asks for the password/PIN that unlocks the UI while the database stays
/// open in memory. `on_secret` only runs when the two fields match.
fn ask_ui_lock_secret(parent: &gtk4::Window, on_secret: Rc<dyn Fn(String)>) {
    let dialog = adw::AlertDialog::builder()
        .heading(crate::i18n::tr("Lock screen password"))
        .body(
            crate::i18n::tr(
                "The database stays open for applications and the browser extension. \
                 Set a password or PIN to unlock the interface.",
            ),
        )
        .build();

    let entry = gtk4::PasswordEntry::new();
    entry.set_placeholder_text(Some(crate::i18n::tr("Password or PIN")));
    entry.set_activates_default(true);
    let confirm = gtk4::PasswordEntry::new();
    confirm.set_placeholder_text(Some(crate::i18n::tr("Confirm password or PIN")));
    confirm.set_activates_default(true);

    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    extra.set_margin_top(12);
    extra.set_margin_bottom(4);
    extra.set_margin_start(12);
    extra.set_margin_end(12);
    extra.append(&entry);
    extra.append(&confirm);
    dialog.set_extra_child(Some(&extra));

    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("ok", crate::i18n::tr("Save"));
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");

    let d = dialog.clone();
    let parent = parent.clone();
    let dialog_parent = parent.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        let secret = entry.text().to_string();
        if secret.is_empty() {
            info(&parent, crate::i18n::tr("Invalid password"), crate::i18n::tr("The password or PIN cannot be left blank."));
        } else if secret != confirm.text() {
            info(&parent, crate::i18n::tr("Invalid password"), crate::i18n::tr("The two entries do not match."));
        } else {
            on_secret(secret);
        }
        d.close();
    });
    dialog.present(Some(&dialog_parent));
}

fn push_usize(appliers: &Appliers, w: &gtk4::SpinButton, set: fn(&mut config::Config, usize)) {
    let w = w.clone();
    appliers.borrow_mut().push(Box::new(move |cfg: &mut config::Config| {
        set(cfg, w.value_as_int() as usize)
    }));
}

fn push_string(
    appliers: &Appliers,
    w: &gtk4::Entry,
    set: fn(&mut config::Config, String),
) {
    let w = w.clone();
    appliers.borrow_mut().push(Box::new(move |cfg: &mut config::Config| {
        set(cfg, w.text().to_string())
    }));
}

fn push_dropdown(
    appliers: &Appliers,
    w: &gtk4::DropDown,
    set: fn(&mut config::Config, u32),
) {
    let w = w.clone();
    appliers.borrow_mut().push(Box::new(move |cfg: &mut config::Config| {
        set(cfg, w.selected())
    }));
}

// ---------------------------------------------------------------------------
// General
// ---------------------------------------------------------------------------

fn general_page(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.add_titled(
        &scrolled(&general_basic_tab(cfg, appliers)),
        Some("basic"),
        crate::i18n::tr("Basic settings"),
    );
    stack.add_titled(
        &scrolled(&autotype_tab(cfg, appliers)),
        Some("autotype"),
        crate::i18n::tr("Auto-Type"),
    );
    tabbed(&stack)
}

fn general_basic_tab(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    section(&content, crate::i18n::tr("Startup"));

    let cb = check(
        &content,
        crate::i18n::tr("Launch only one instance of KeepassGTK"),
        cfg.single_instance,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.single_instance = v);

    let cb = check(
        &content,
        crate::i18n::tr("Start KeepassGTK Automatically with System Startup"),
        cfg.start_with_system,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.start_with_system = v);

    let cb = check(
        &content,
        crate::i18n::tr("Start program with minimized window"),
        cfg.start_minimized,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.start_minimized = v);

    let cb = check(
        &content,
        crate::i18n::tr("Minimize the window after unlocking the database"),
        cfg.minimize_after_unlock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.minimize_after_unlock = v);

    let (cb, spin) = check_spin(
        &content,
        crate::i18n::tr("Remember previously used databases"),
        cfg.remember_last_databases,
        0,
        1.0,
        99.0,
        1.0,
        cfg.recent_databases_count as f64,
        Some(crate::i18n::tr("files")),
    );
    push_bool(appliers, &cb, |c, v| c.remember_last_databases = v);
    push_u32(appliers, &spin, |c, v| c.recent_databases_count = v);

    let cb = check(
        &content,
        crate::i18n::tr("Load previously opened databases at startup"),
        cfg.load_previous_databases,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.load_previous_databases = v);

    let cb = check(
        &content,
        crate::i18n::tr("Remember the key file and security dongles for the database"),
        cfg.remember_key_files,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.remember_key_files = v);

    let (cb, spin) = check_spin(
        &content,
        crate::i18n::tr("On database unlock, show entries that will expire within"),
        cfg.show_expiring_entries,
        0,
        1.0,
        365.0,
        1.0,
        cfg.expiring_entries_days as f64,
        Some(crate::i18n::tr("days")),
    );
    push_bool(appliers, &cb, |c, v| c.show_expiring_entries = v);
    push_u32(appliers, &spin, |c, v| c.expiring_entries_days = v);

    section(&content, crate::i18n::tr("Interface"));

    let cb = check(
        &content,
        crate::i18n::tr("Show system tray icon"),
        cfg.show_tray_icon,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.show_tray_icon = v);

    let cb = check(
        &content,
        crate::i18n::tr("Keep in background when closing window"),
        cfg.keep_in_background,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.keep_in_background = v);

    section(&content, crate::i18n::tr("File manager"));

    let cb = check(
        &content,
        crate::i18n::tr("Automatically saves after each change"),
        cfg.auto_save,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.auto_save = v);

    let cb = check(
        &content,
        crate::i18n::tr("Automatically saves when locking database"),
        cfg.auto_save_on_lock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.auto_save_on_lock = v);

    let cb = check(
        &content,
        crate::i18n::tr("Automatically saves non-data changes when locking the database"),
        cfg.auto_save_non_data_on_lock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.auto_save_non_data_on_lock = v);

    let cb = check(
        &content,
        crate::i18n::tr("Automatically reload the database when there are external modifications"),
        cfg.auto_reload_on_external_change,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.auto_reload_on_external_change = v);

    let cb = check(
        &content,
        crate::i18n::tr("Back up the database before saving"),
        cfg.backup_before_save,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.backup_before_save = v);

    // Backup destination
    {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row.set_margin_start(24);
        row.append(&gtk4::Label::new(Some(crate::i18n::tr("Target format:"))));
        let entry = entry_with(&cfg.backup_destination, 30);
        entry.set_hexpand(true);
        row.append(&entry);
        push_string(appliers, &entry, |c, v| c.backup_destination = v);
        let button = gtk4::Button::from_icon_name("folder-open-symbolic");
        button.set_tooltip_text(Some(crate::i18n::tr("Choose the folder")));
        row.append(&button);
        content.append(&row);
    }

    let cb = check(
        &content,
        crate::i18n::tr("Use alternative save method (may resolve issues with Dropbox, Google Drive, GVFS, etc.)"),
        cfg.use_alternative_save,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.use_alternative_save = v);

    {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row.set_margin_start(24);
        let dd = gtk4::DropDown::from_strings(&[
            crate::i18n::tr("Temporary file moved to local"),
            crate::i18n::tr("Write directly to file"),
        ]);
        dd.set_selected(cfg.alternative_save_method.min(1));
        dd.set_hexpand(true);
        dd.set_sensitive(cfg.use_alternative_save);
        let cb_clone = cb.clone();
        let dd_clone = dd.clone();
        cb_clone.connect_toggled(move |c| dd_clone.set_sensitive(c.is_active()));
        push_dropdown(appliers, &dd, |c, v| c.alternative_save_method = v);
        row.append(&dd);
        content.append(&row);
    }

    section(&content, crate::i18n::tr("Input Management"));

    let cb = check(
        &content,
        crate::i18n::tr("Show confirmation before moving entries to trash"),
        cfg.confirm_move_to_recycle_bin,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.confirm_move_to_recycle_bin = v);

    let cb = check(
        &content,
        crate::i18n::tr("Copy data on double-click in the displayed entry"),
        cfg.copy_on_double_click,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.copy_on_double_click = v);

    let cb = check(
        &content,
        crate::i18n::tr("Open the browser by double-clicking the URL field in the displayed entry"),
        cfg.open_url_on_double_click,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.open_url_on_double_click = v);

    section(&content, crate::i18n::tr("Appearance and passwords"));

    {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row.append(&gtk4::Label::new(Some(crate::i18n::tr("Theme:"))));
        let dd = gtk4::DropDown::from_strings(&[crate::i18n::tr("System"), crate::i18n::tr("Light"), crate::i18n::tr("Dark")]);
        dd.set_selected(match cfg.theme.as_str() {
            "light" => 1,
            "dark" => 2,
            _ => 0,
        });
        let dd_clone = dd.clone();
        appliers.borrow_mut().push(Box::new(move |c: &mut config::Config| {
            c.theme = match dd_clone.selected() {
                1 => "light".into(),
                2 => "dark".into(),
                _ => "system".into(),
            };
        }));
        row.append(&dd);
        content.append(&row);
    }

    let spin = label_spin(
        &content,
        crate::i18n::tr("Generated password length:"),
        8.0,
        128.0,
        1.0,
        cfg.password_length as f64,
        Some(crate::i18n::tr("characters")),
    );
    push_usize(appliers, &spin, |c, v| c.password_length = v);

    content.upcast()
}

fn autotype_tab(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Use the entry title to match the window for global Auto-Type"),
        cfg.autotype_title_matching,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.autotype_title_matching = v);

    let cb = check(
        &content,
        crate::i18n::tr("Use the entry URL to match the window for global Auto-Type"),
        cfg.autotype_url_matching,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.autotype_url_matching = v);

    let cb = check(
        &content,
        crate::i18n::tr("Always ask before running Auto-Type"),
        cfg.autotype_ask_before,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.autotype_ask_before = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide expired entries from Auto-Type"),
        cfg.autotype_hide_expired,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.autotype_hide_expired = v);

    let cb = check(
        &content,
        crate::i18n::tr("Relock the previously locked database after running Auto-Type"),
        cfg.autotype_relock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.autotype_relock = v);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .margin_top(18)
        .margin_start(40)
        .build();

    grid.attach(&form_label(crate::i18n::tr("Global Auto-Type shortcut:")), 0, 0, 1, 1);
    let shortcut = entry_with(&cfg.autotype_global_shortcut, 16);
    grid.attach(&shortcut, 1, 0, 1, 1);
    push_string(appliers, &shortcut, |c, v| c.autotype_global_shortcut = v);

    grid.attach(
        &form_label(crate::i18n::tr("Remember last entered entry for:")),
        0,
        1,
        1,
        1,
    );
    let remember = spin(1.0, 3600.0, 1.0, cfg.autotype_remember_entry_secs as f64);
    let remember_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    remember_row.append(&remember);
    remember_row.append(&unit_label("seg"));
    grid.attach(&remember_row, 1, 1, 1, 1);
    push_u32(appliers, &remember, |c, v| c.autotype_remember_entry_secs = v);

    grid.attach(
        &form_label(crate::i18n::tr("Auto-Type start delay:")),
        0,
        2,
        1,
        1,
    );
    let start = spin(0.0, 10000.0, 10.0, cfg.autotype_start_delay_ms as f64);
    let start_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    start_row.append(&start);
    start_row.append(&unit_label("ms"));
    grid.attach(&start_row, 1, 2, 1, 1);
    push_u32(appliers, &start, |c, v| c.autotype_start_delay_ms = v);

    grid.attach(
        &form_label(crate::i18n::tr("Auto-Type delay:")),
        0,
        3,
        1,
        1,
    );
    let typing = spin(0.0, 5000.0, 1.0, cfg.autotype_key_delay_ms as f64);
    let typing_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    typing_row.append(&typing);
    typing_row.append(&unit_label("ms"));
    grid.attach(&typing_row, 1, 3, 1, 1);
    push_u32(appliers, &typing, |c, v| c.autotype_key_delay_ms = v);

    content.append(&grid);
    content.upcast()
}

// ---------------------------------------------------------------------------
// Security
// ---------------------------------------------------------------------------

fn security_page(
    cfg: &config::Config,
    appliers: &Appliers,
    parent: &gtk4::Window,
) -> gtk4::Widget {
    let content = page_box();

    section(&content, crate::i18n::tr("Timeouts"));

    let (cb, spin_v) = check_spin(
        &content,
        crate::i18n::tr("Clear clipboard after"),
        cfg.clear_clipboard,
        0,
        1.0,
        3600.0,
        1.0,
        cfg.clipboard_timeout as f64,
        Some("seg"),
    );
    push_bool(appliers, &cb, |c, v| c.clear_clipboard = v);
    push_u64(appliers, &spin_v, |c, v| c.clipboard_timeout = v);

    let (cb, spin_v) = check_spin(
        &content,
        crate::i18n::tr("Lock databases after inactivity of"),
        cfg.lock_on_inactivity,
        0,
        1.0,
        86400.0,
        10.0,
        cfg.lock_timeout_seconds as f64,
        Some("seg"),
    );
    push_bool(appliers, &cb, |c, v| c.lock_on_inactivity = v);
    push_u64(appliers, &spin_v, |c, v| c.lock_timeout_seconds = v);

    let (cb, spin_v) = check_spin(
        &content,
        crate::i18n::tr("Clear search after"),
        cfg.clear_search,
        0,
        1.0,
        1440.0,
        1.0,
        cfg.clear_search_minutes as f64,
        Some("min"),
    );
    push_bool(appliers, &cb, |c, v| c.clear_search = v);
    push_u32(appliers, &spin_v, |c, v| c.clear_search_minutes = v);

    section(&content, crate::i18n::tr("Lock Options"));

    let cb = check(
        &content,
        crate::i18n::tr("Enable quick database unlock (Touch ID / Windows Hello)"),
        cfg.quick_unlock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.quick_unlock = v);

    let cb = check(
        &content,
        crate::i18n::tr("Lock databases when the session is locked or the lid is closed"),
        cfg.lock_on_session_lock,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.lock_on_session_lock = v);

    let cb = check(
        &content,
        crate::i18n::tr("Lock databases after minimizing the window"),
        cfg.lock_on_minimize,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.lock_on_minimize = v);

    section(&content, crate::i18n::tr("Lock screen"));

    let description = gtk4::Label::new(Some(
        crate::i18n::tr(
            "Keeps the database decrypted in memory so applications and the browser \
             extension can keep accessing it while the interface asks for the password \
             or PIN set below.",
        ),
    ));
    description.set_wrap(true);
    description.set_xalign(0.0);
    description.add_css_class("dim-label");
    content.append(&description);

    let keep_cb = check(
        &content,
        crate::i18n::tr("Keep the database open for applications and browser extension"),
        cfg.keep_database_open,
        0,
    );
    push_bool(appliers, &keep_cb, |c, v| c.keep_database_open = v);

    let secret: Rc<RefCell<(String, String)>> = Rc::new(RefCell::new((
        cfg.ui_lock_hash.clone(),
        cfg.ui_lock_salt.clone(),
    )));
    {
        let secret = secret.clone();
        appliers
            .borrow_mut()
            .push(Box::new(move |c: &mut config::Config| {
                let (hash, salt) = secret.borrow().clone();
                c.ui_lock_hash = hash;
                c.ui_lock_salt = salt;
            }));
    }

    let status = gtk4::Label::new(None);
    status.set_xalign(0.0);
    status.set_hexpand(true);
    status.add_css_class("dim-label");
    let set_btn = gtk4::Button::with_label(crate::i18n::tr("Set password..."));
    let clear_btn = gtk4::Button::with_label(crate::i18n::tr("Remove"));
    let lock_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    lock_row.append(&status);
    lock_row.append(&set_btn);
    lock_row.append(&clear_btn);
    content.append(&lock_row);

    let (idle_cb, idle_spin) = check_spin(
        &content,
        crate::i18n::tr("Lock the interface after inactivity of"),
        cfg.ui_lock_on_idle,
        0,
        1.0,
        86400.0,
        10.0,
        cfg.ui_lock_idle_seconds as f64,
        Some("seg"),
    );
    push_bool(appliers, &idle_cb, |c, v| c.ui_lock_on_idle = v);
    push_u64(appliers, &idle_spin, |c, v| c.ui_lock_idle_seconds = v);

    let hide_cb = check(
        &content,
        crate::i18n::tr("Lock the interface when the window is closed"),
        cfg.ui_lock_on_hide,
        0,
    );
    push_bool(appliers, &hide_cb, |c, v| c.ui_lock_on_hide = v);

    let refresh_status: Rc<dyn Fn()> = {
        let status = status.clone();
        let clear_btn = clear_btn.clone();
        let secret = secret.clone();
        let keep_cb = keep_cb.clone();
        let idle_cb = idle_cb.clone();
        let idle_spin = idle_spin.clone();
        let hide_cb = hide_cb.clone();
        Rc::new(move || {
            let has = !secret.borrow().0.is_empty();
            status.set_text(if has {
                crate::i18n::tr("Lock screen password set")
            } else {
                crate::i18n::tr("No lock screen password set")
            });
            clear_btn.set_visible(has);
            // The two automatic lock options only make sense while the
            // database stays open and a UI lock secret exists.
            let sensitive = keep_cb.is_active() && has;
            idle_cb.set_sensitive(sensitive);
            idle_spin.set_sensitive(sensitive);
            hide_cb.set_sensitive(sensitive);
        })
    };
    refresh_status();
    {
        let refresh_status = refresh_status.clone();
        keep_cb.connect_toggled(move |_| refresh_status());
    }

    {
        let secret = secret.clone();
        let refresh_status = refresh_status.clone();
        let keep_cb = keep_cb.clone();
        let parent = parent.clone();
        set_btn.connect_clicked(move |_| {
            let secret = secret.clone();
            let refresh_status = refresh_status.clone();
            let keep_cb = keep_cb.clone();
            ask_ui_lock_secret(
                &parent,
                Rc::new(move |value| {
                    *secret.borrow_mut() = config::new_ui_lock_secret(&value);
                    keep_cb.set_active(true);
                    refresh_status();
                }),
            );
        });
    }
    {
        let secret = secret.clone();
        let refresh_status = refresh_status.clone();
        let keep_cb = keep_cb.clone();
        clear_btn.connect_clicked(move |_| {
            *secret.borrow_mut() = (String::new(), String::new());
            keep_cb.set_active(false);
            refresh_status();
        });
    }

    section(&content, crate::i18n::tr("Convenience"));

    let cb = check(
        &content,
        crate::i18n::tr("Use placeholder for empty password fields"),
        cfg.hide_empty_password_placeholders,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_empty_password_placeholders = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide passwords when editing them"),
        cfg.hide_passwords_while_editing,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_passwords_while_editing = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide usernames when editing them"),
        cfg.hide_usernames,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_usernames = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide passwords in the entry preview pane"),
        cfg.hide_passwords_in_preview,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_passwords_in_preview = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide TOTP in the entry preview pane"),
        cfg.hide_totp_in_preview,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_totp_in_preview = v);

    let cb = check(
        &content,
        crate::i18n::tr("Hide notes in the entry preview pane"),
        cfg.hide_notes_in_preview,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.hide_notes_in_preview = v);

    section(&content, crate::i18n::tr("Privacy"));

    let cb = check(
        &content,
        crate::i18n::tr("Use the DuckDuckGo service to download icons from websites"),
        cfg.download_favicons,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.download_favicons = v);

    content.upcast()
}

// ---------------------------------------------------------------------------
// Browser Integration
// ---------------------------------------------------------------------------

fn browser_page(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.add_titled(
        &scrolled(&browser_general_tab(cfg, appliers)),
        Some("general"),
        crate::i18n::tr("General"),
    );
    stack.add_titled(
        &scrolled(&browser_advanced_tab(cfg, appliers)),
        Some("advanced"),
        crate::i18n::tr("Advanced"),
    );
    tabbed(&stack)
}

fn browser_general_tab(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Enable browser integration"),
        cfg.browser_integration,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.browser_integration = v);

    let description = gtk4::Label::new(None);
    description.set_markup(crate::i18n::tr(
        "Browsers installed using Snap or Flatpak are not supported. The KeepassGTK browser extension is required for browser integration to work. Download it on the <a href=\"https://github.com/alexcavecchia/KeepassGTK\">project page</a>",
    ));
    description.set_wrap(true);
    description.set_xalign(0.0);
    description.set_margin_start(24);
    description.set_margin_top(4);
    description.set_margin_bottom(8);
    description.connect_activate_link(|_, uri| {
        gtk4::show_uri(None::<&gtk4::Window>, uri, 0);
        gtk4::glib::Propagation::Stop
    });
    content.append(&description);

    let label = gtk4::Label::new(Some(crate::i18n::tr("Enable integration for these browsers:")));
    label.set_xalign(0.0);
    label.set_margin_top(6);
    content.append(&label);

    let grid = gtk4::Grid::builder()
        .column_spacing(18)
        .row_spacing(4)
        .margin_start(24)
        .build();

    let browsers: [(&str, bool, fn(&mut config::Config, bool)); 7] = [
        ("Google Chrome", cfg.browser_chrome, |c, v| c.browser_chrome = v),
        ("Firefox", cfg.browser_firefox, |c, v| c.browser_firefox = v),
        ("Tor Browser", cfg.browser_tor, |c, v| c.browser_tor = v),
        ("Edge", cfg.browser_edge, |c, v| c.browser_edge = v),
        ("Chromium", cfg.browser_chromium, |c, v| c.browser_chromium = v),
        ("Vivaldi", cfg.browser_vivaldi, |c, v| c.browser_vivaldi = v),
        ("Brave", cfg.browser_brave, |c, v| c.browser_brave = v),
    ];
    for (i, (name, active, setter)) in browsers.iter().enumerate() {
        let cb = gtk4::CheckButton::with_label(name);
        cb.set_active(*active);
        grid.attach(&cb, (i % 2) as i32, (i / 2) as i32, 1, 1);
        let cb2 = cb.clone();
        let setter = *setter;
        appliers
            .borrow_mut()
            .push(Box::new(move |c: &mut config::Config| setter(c, cb2.is_active())));
    }
    content.append(&grid);

    let cb = check(
        &content,
        crate::i18n::tr("Ask to unlock the database if it is locked"),
        cfg.browser_ask_unlock,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.browser_ask_unlock = v);

    let cb = check(
        &content,
        crate::i18n::tr("Match the URL scheme (example: https://example.com)"),
        cfg.browser_match_url_scheme,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.browser_match_url_scheme = v);

    let cb = check(
        &content,
        crate::i18n::tr("Return only the best-matching credentials"),
        cfg.browser_best_match_only,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.browser_best_match_only = v);

    let cb = check(
        &content,
        crate::i18n::tr("Allow returning expired credentials"),
        cfg.browser_allow_expired,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.browser_allow_expired = v);

    let cb = check(
        &content,
        crate::i18n::tr("Search all databases for matching credentials"),
        cfg.browser_search_all_databases,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.browser_search_all_databases = v);

    content.upcast()
}

fn browser_advanced_tab(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Notify when a browser connects"),
        cfg.browser_notify,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.browser_notify = v);

    let note = gtk4::Label::new(Some(
        crate::i18n::tr(
            "Browsers installed via Snap or Flatpak need additional permissions \
             to access the integration service.",
        ),
    ));
    note.set_wrap(true);
    note.set_xalign(0.0);
    note.add_css_class("dim-label");
    note.set_margin_top(12);
    content.append(&note);

    content.upcast()
}

// ---------------------------------------------------------------------------
// SSH Agent
// ---------------------------------------------------------------------------

fn ssh_page(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Enable integration with SSH agent"),
        cfg.ssh_agent,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.ssh_agent = v);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .margin_top(18)
        .margin_start(60)
        .build();

    let auth_sock = std::env::var("SSH_AUTH_SOCK").unwrap_or_else(|_| "—".to_string());

    grid.attach(&form_label(crate::i18n::tr("SSH_AUTH_SOCK value")), 0, 0, 1, 1);
    let value = gtk4::Label::new(Some(&auth_sock));
    value.set_xalign(0.0);
    value.set_hexpand(true);
    value.add_css_class("dim-label");
    grid.attach(&value, 1, 0, 1, 1);

    grid.attach(&form_label(crate::i18n::tr("SSH_AUTH_SOCK override")), 0, 1, 1, 1);
    let over_sock = entry_with(&cfg.ssh_auth_sock_override, 12);
    over_sock.set_hexpand(true);
    grid.attach(&over_sock, 1, 1, 1, 1);
    push_string(appliers, &over_sock, |c, v| c.ssh_auth_sock_override = v);

    grid.attach(&form_label(crate::i18n::tr("SSH_SK_PROVIDER value")), 0, 2, 1, 1);
    let provider = gtk4::Label::new(Some("internal"));
    provider.set_xalign(0.0);
    provider.add_css_class("dim-label");
    grid.attach(&provider, 1, 2, 1, 1);

    grid.attach(&form_label(crate::i18n::tr("SSH_SK_PROVIDER override")), 0, 3, 1, 1);
    let over_provider = entry_with(&cfg.ssh_sk_provider_override, 12);
    over_provider.set_hexpand(true);
    grid.attach(&over_provider, 1, 3, 1, 1);
    push_string(appliers, &over_provider, |c, v| {
        c.ssh_sk_provider_override = v
    });

    content.append(&grid);
    content.upcast()
}

// ---------------------------------------------------------------------------
// KeeShare
// ---------------------------------------------------------------------------

fn keeshare_page(cfg: &config::Config, appliers: &Appliers) -> gtk4::Widget {
    let content = page_box();

    section(&content, crate::i18n::tr("Active"));

    {
        // Side by side on wide pages would force a wide minimum; a vertical
        // column keeps both checks readable at any width.
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let import = gtk4::CheckButton::with_label(crate::i18n::tr("Allow import"));
        import.set_active(cfg.keeshare_import);
        let warnings = gtk4::CheckButton::with_label(crate::i18n::tr("Show only warnings and errors"));
        warnings.set_active(cfg.keeshare_show_only_warnings);
        row.append(&import);
        row.append(&warnings);
        content.append(&row);
        push_bool(appliers, &import, |c, v| c.keeshare_import = v);
        push_bool(appliers, &warnings, |c, v| {
            c.keeshare_show_only_warnings = v
        });
    }

    let export = check(
        &content,
        crate::i18n::tr("Allow export"),
        cfg.keeshare_export,
        0,
    );
    push_bool(appliers, &export, |c, v| c.keeshare_export = v);

    section(&content, crate::i18n::tr("Custom certificate"));

    let signer_default = if cfg.keeshare_signer.is_empty() {
        std::env::var("USER").unwrap_or_else(|_| crate::i18n::tr("user").into())
    } else {
        cfg.keeshare_signer.clone()
    };

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .margin_top(6)
        .margin_start(24)
        .build();

    grid.attach(&form_label(crate::i18n::tr("Signer:")), 0, 0, 1, 1);
    let signer = entry_with(&signer_default, 24);
    signer.set_hexpand(true);
    grid.attach(&signer, 1, 0, 1, 1);
    push_string(appliers, &signer, |c, v| c.keeshare_signer = v);

    grid.attach(&form_label(crate::i18n::tr("Fingerprint:")), 0, 1, 1, 1);
    let fingerprint_text = if cfg.keeshare_fingerprint.is_empty() {
        String::new()
    } else {
        cfg.keeshare_fingerprint.clone()
    };
    let fingerprint = entry_with(&fingerprint_text, 40);
    fingerprint.set_editable(false);
    fingerprint.set_hexpand(true);
    let css = gtk4::CssProvider::new();
    css.load_from_string("entry.keeshare-fingerprint { font-family: monospace; }");
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    fingerprint.add_css_class("keeshare-fingerprint");
    grid.attach(&fingerprint, 1, 1, 1, 1);
    push_string(appliers, &fingerprint, |c, v| c.keeshare_fingerprint = v);

    let generate = gtk4::Button::with_label(crate::i18n::tr("Generate"));
    generate.set_halign(gtk4::Align::Start);
    generate.set_margin_start(24);
    {
        let fingerprint = fingerprint.clone();
        generate.connect_clicked(move |_| {
            fingerprint.set_text(&random_fingerprint());
        });
    }

    content.append(&grid);
    content.append(&generate);
    content.upcast()
}

fn random_fingerprint() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let bytes: Vec<u8> = (0..20).map(|_| rng.gen_range(0..=255u8)).collect();
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

// ---------------------------------------------------------------------------
// Secret Service Integration
// ---------------------------------------------------------------------------

fn secret_service_page(
    cfg: &config::Config,
    appliers: &Appliers,
    window: &gtk4::Window,
) -> gtk4::Widget {
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.add_titled(
        &scrolled(&secret_service_general_tab(cfg, appliers, window)),
        Some("general"),
        crate::i18n::tr("General"),
    );
    stack.add_titled(
        &scrolled(&secret_service_auth_tab(cfg, appliers, window)),
        Some("authorization"),
        crate::i18n::tr("Authorization"),
    );
    tabbed(&stack)
}

fn secret_service_general_tab(
    cfg: &config::Config,
    appliers: &Appliers,
    window: &gtk4::Window,
) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Enable KeepassGTK Freedesktop.org Secret Service integration"),
        cfg.secret_service,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.secret_service = v);

    let cb = check(
        &content,
        crate::i18n::tr("Show a notification when clients obtain passwords"),
        cfg.secret_service_notify,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.secret_service_notify = v);

    let cb = check(
        &content,
        crate::i18n::tr("Confirm when clients obtain passwords"),
        cfg.secret_service_confirm_read,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.secret_service_confirm_read = v);

    let cb = check(
        &content,
        crate::i18n::tr("Confirm when clients request removal"),
        cfg.secret_service_confirm_delete,
        24,
    );
    push_bool(appliers, &cb, |c, v| c.secret_service_confirm_delete = v);

    let cb = check(
        &content,
        crate::i18n::tr("Ask to unlock the database before searching"),
        cfg.secret_service_unlock_before_search,
        24,
    );
    push_bool(appliers, &cb, |c, v| {
        c.secret_service_unlock_before_search = v
    });

    let label = gtk4::Label::new(Some(crate::i18n::tr("Exposed database groups:")));
    label.set_xalign(0.0);
    label.set_margin_top(18);
    content.append(&label);

    // Simple three-column table.
    let table = gtk4::Grid::builder()
        .column_spacing(24)
        .row_spacing(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    table.set_hexpand(true);

    for (col, title) in [
        crate::i18n::tr("File Name"),
        crate::i18n::tr("Group"),
        crate::i18n::tr("Manage"),
    ]
    .iter()
    .enumerate()
    {
        let head = gtk4::Label::new(Some(title));
        head.add_css_class("dim-label");
        head.add_css_class("caption");
        head.set_xalign(0.0);
        head.set_hexpand(col == 0);
        table.attach(&head, col as i32, 0, 1, 1);
    }
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_hexpand(true);
    table.attach(&sep, 0, 1, 3, 1);

    let file_name = db::path()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "—".to_string());
    let file = gtk4::Label::new(Some(&file_name));
    file.set_xalign(0.0);
    file.set_hexpand(true);
    table.attach(&file, 0, 2, 1, 1);

    let group = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = gtk4::Image::from_icon_name("folder-symbolic");
    let group_label = gtk4::Label::new(Some(crate::i18n::tr("Root")));
    group.append(&icon);
    group.append(&group_label);
    table.attach(&group, 1, 2, 1, 1);

    let manage = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    let edit = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit.add_css_class("flat");
    edit.set_tooltip_text(Some(crate::i18n::tr("Manage exposed group")));
    let lock = gtk4::Button::from_icon_name("system-lock-screen-symbolic");
    lock.add_css_class("flat");
    lock.set_tooltip_text(Some(crate::i18n::tr("Block group")));
    {
        let window = window.clone();
        edit.connect_clicked(move |_| {
            info(
                &window,
                crate::i18n::tr("Exposed groups"),
                crate::i18n::tr("Exposed group management will be available in a future release."),
            );
        });
    }
    {
        let window = window.clone();
        lock.connect_clicked(move |_| {
            info(
                &window,
                crate::i18n::tr("Exposed groups"),
                crate::i18n::tr("Exposed group management will be available in a future release."),
            );
        });
    }
    manage.append(&edit);
    manage.append(&lock);
    table.attach(&manage, 2, 2, 1, 1);

    content.append(&table);
    content.upcast()
}

fn secret_service_auth_tab(
    cfg: &config::Config,
    appliers: &Appliers,
    window: &gtk4::Window,
) -> gtk4::Widget {
    let content = page_box();

    let cb = check(
        &content,
        crate::i18n::tr("Restrict access to authorized applications"),
        cfg.secret_service_whitelist_enabled,
        0,
    );
    push_bool(appliers, &cb, |c, v| c.secret_service_whitelist_enabled = v);

    let hint = gtk4::Label::new(Some(
        crate::i18n::tr(
            "With the restriction enabled, only the programs in this list can read and \
             write passwords through the Secret Service. An empty list blocks all \
             programs. Entries can be the full executable path \
             (/usr/bin/firefox) or just the name (firefox).",
        ),
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    hint.set_margin_start(36);
    content.append(&hint);

    let apps: Rc<RefCell<Vec<String>>> =
        Rc::new(RefCell::new(cfg.secret_service_allowed_apps.clone()));

    let list = gtk4::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.set_margin_top(12);
    content.append(&list);

    let empty = gtk4::Label::new(Some(crate::i18n::tr("No authorized applications.")));
    empty.set_xalign(0.0);
    empty.add_css_class("dim-label");
    empty.set_margin_top(6);
    empty.set_margin_start(12);
    content.append(&empty);

    refresh_allowed_apps(&list, &empty, &apps);

    let add = gtk4::Button::with_label(crate::i18n::tr("Add app…"));
    add.add_css_class("pill");
    add.set_halign(gtk4::Align::Start);
    add.set_margin_top(12);
    content.append(&add);
    {
        let apps = apps.clone();
        let list = list.clone();
        let empty = empty.clone();
        let window = window.clone();
        add.connect_clicked(move |_| {
            let apps = apps.clone();
            let list = list.clone();
            let empty = empty.clone();
            crate::gui::window::choose_file(
                &window,
                crate::i18n::tr("Select application"),
                gtk4::FileChooserAction::Open,
                crate::i18n::tr("Add"),
                None,
                move |path| {
                    let value = path.to_string_lossy().to_string();
                    let mut entries = apps.borrow_mut();
                    if !entries.iter().any(|entry| entry == &value) {
                        entries.push(value);
                    }
                    drop(entries);
                    refresh_allowed_apps(&list, &empty, &apps);
                },
            );
        });
    }

    appliers.borrow_mut().push(Box::new(move |c: &mut config::Config| {
        c.secret_service_allowed_apps = apps.borrow().clone();
    }));

    content.upcast()
}

/// Rebuilds the whitelist rows from `apps`.
fn refresh_allowed_apps(
    list: &gtk4::ListBox,
    empty: &gtk4::Label,
    apps: &Rc<RefCell<Vec<String>>>,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    empty.set_visible(apps.borrow().is_empty());
    for app in apps.borrow().iter() {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(false);
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(12);
        line.set_margin_end(6);

        let icon = gtk4::Image::from_icon_name("application-x-executable-symbolic");
        let label = gtk4::Label::new(Some(app));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        label.set_tooltip_text(Some(app));

        let remove = gtk4::Button::from_icon_name("user-trash-symbolic");
        remove.add_css_class("flat");
        remove.set_tooltip_text(Some(crate::i18n::tr("Remove")));
        {
            let apps = apps.clone();
            let list = list.clone();
            let empty = empty.clone();
            let app = app.clone();
            remove.connect_clicked(move |_| {
                apps.borrow_mut().retain(|entry| entry != &app);
                refresh_allowed_apps(&list, &empty, &apps);
            });
        }

        line.append(&icon);
        line.append(&label);
        line.append(&remove);
        row.set_child(Some(&line));
        list.append(&row);
    }
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

fn info(parent: &impl IsA<gtk4::Window>, heading: &str, body: &str) {
    let parent: gtk4::Window = parent.clone().upcast();
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_close_response("ok");
    dialog.present(Some(&parent));
}
