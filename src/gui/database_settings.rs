//! Database settings page, modeled on the KeePassXC "Database Settings"
//! window. It replaces the main view inside the application window.
//!
//! The page keeps every edited value in a single [`State`] and writes it to
//! the database only when the user presses Apply. Actions that operate on
//! existing data (browser keys, custom icons, root UUID) run immediately and
//! refresh their table, which mirrors how KeePassXC behaves.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::core::{config, db};

fn page_meta() -> [(&'static str, &'static str, &'static str); 6] {
    [
        ("general", crate::i18n::tr("General"), "drive-harddisk-symbolic"),
        ("security", crate::i18n::tr("Security"), "security-high-symbolic"),
        (
            "browser",
            crate::i18n::tr("Browser Integration"),
            "web-browser-symbolic",
        ),
        ("keeshare", "KeeShare", "keepassgtk-emblem-shared-symbolic"),
        (
            "secret",
            crate::i18n::tr("Integration with Secret…"),
            "channel-secure-symbolic",
        ),
        (
            "maintenance",
            crate::i18n::tr("Maintenance"),
            "applications-engineering-symbolic",
        ),
    ]
}

#[derive(Clone, PartialEq)]
struct State {
    name: String,
    description: String,
    default_username: String,
    display_name: String,
    color: Option<String>,
    icon: i32,
    history_limit_items: bool,
    history_max_items: u32,
    history_limit_size: bool,
    history_max_size_mb: u32,
    recycle_bin: bool,
    compression: bool,
    autosave: bool,
    autosave_delay: u32,
    secret_service_enabled: bool,
    secret_service_group: String,
    outer_cipher: String,
    inner_cipher: String,
}

impl State {
    fn load(settings: &db::DatabaseSettings, cfg: &config::Config, cipher: &db::CipherInfo) -> Self {
        Self {
            name: settings.name.clone(),
            description: settings.description.clone(),
            default_username: settings.default_username.clone(),
            display_name: settings.display_name.clone(),
            color: (!settings.color.is_empty()).then(|| settings.color.clone()),
            icon: settings.icon,
            history_limit_items: settings.history_limit_items,
            history_max_items: settings.history_max_items,
            history_limit_size: settings.history_limit_size,
            history_max_size_mb: settings.history_max_size_mb,
            recycle_bin: settings.recycle_bin,
            compression: settings.compression,
            autosave: cfg.auto_save,
            autosave_delay: cfg.auto_save_delay_min,
            secret_service_enabled: settings.secret_service_enabled,
            secret_service_group: settings.secret_service_group.clone(),
            outer_cipher: cipher.outer.clone(),
            inner_cipher: cipher.inner.clone(),
        }
    }

    fn to_db_settings(&self) -> db::DatabaseSettings {
        db::DatabaseSettings {
            name: self.name.clone(),
            description: self.description.clone(),
            default_username: self.default_username.clone(),
            display_name: self.display_name.clone(),
            color: self.color.clone().unwrap_or_default(),
            icon: self.icon,
            history_limit_items: self.history_limit_items,
            history_max_items: self.history_max_items,
            history_limit_size: self.history_limit_size,
            history_max_size_mb: self.history_max_size_mb,
            recycle_bin: self.recycle_bin,
            compression: self.compression,
            secret_service_enabled: self.secret_service_enabled,
            secret_service_group: self.secret_service_group.clone(),
        }
    }
}

/// Builds the database settings page that replaces the main view inside the
/// application window. `on_close` returns to the main view.
pub fn build(parent: &impl IsA<gtk4::Window>, on_close: Rc<dyn Fn()>) -> gtk4::Widget {
    build_at(parent, on_close, "general")
}

/// Same as [`build`], starting on the page named `initial`.
pub fn build_at(
    parent: &impl IsA<gtk4::Window>,
    on_close: Rc<dyn Fn()>,
    initial: &str,
) -> gtk4::Widget {
    let Some(settings) = db::database_settings() else {
        return gtk4::Box::new(gtk4::Orientation::Vertical, 0).upcast();
    };
    let parent_window: gtk4::Window = parent.clone().upcast();
    let cfg = config::load();
    let cipher = db::cipher_info().unwrap_or_default();
    let state = Rc::new(RefCell::new(State::load(&settings, &cfg, &cipher)));

    let sidebar = crate::gui::page::nav_list();

    let stack = gtk4::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);

    let toast_overlay = adw::ToastOverlay::new();

    let pages: Vec<gtk4::Widget> = vec![
        general_page(&parent_window, &state).upcast(),
        security_page(&parent_window, &state, &toast_overlay, &cipher).upcast(),
        browser_page(&parent_window, &toast_overlay).upcast(),
        keeshare_page().upcast(),
        secret_service_page(&parent_window, &state, cfg.secret_service).upcast(),
        maintenance_page(&parent_window, &toast_overlay).upcast(),
    ];

    for (index, ((name, title, icon), page)) in
        page_meta().iter().zip(pages.into_iter()).enumerate()
    {
        stack.add_named(&crate::gui::page::scrollable(&page), Some(name));
        sidebar.append(&crate::gui::page::nav_row(icon, title, index));
    }

    {
        let stack = stack.clone();
        sidebar.connect_row_selected(move |_, row| {
            if let Some(row) = row {
                if let Some((name, _, _)) = page_meta().get(row.index() as usize) {
                    stack.set_visible_child_name(name);
                }
            }
        });
    }

    // ------------------------------------------------------------------
    // Header actions
    // ------------------------------------------------------------------
    // The Apply/Cancel buttons live in the content header bar and stay
    // hidden until a value actually differs from the snapshot loaded above.
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cancel = gtk4::Button::with_label(crate::i18n::tr("Cancel"));
    let apply = gtk4::Button::with_label(crate::i18n::tr("Apply"));
    apply.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&apply);
    for button in [&cancel, &apply] {
        button.set_visible(false);
    }

    let body = crate::gui::page::split(
        crate::i18n::tr("Database Settings"),
        &sidebar,
        &stack,
        on_close.clone(),
        None,
        Some(actions.upcast_ref()),
    );
    toast_overlay.set_child(Some(&body));

    let baseline = Rc::new(RefCell::new(state.borrow().clone()));

    // ------------------------------------------------------------------
    // Save wiring
    // ------------------------------------------------------------------
    let initial_cipher = (cipher.outer.clone(), cipher.inner.clone());
    let save_now: Rc<dyn Fn() -> Result<(), String>> = {
        let state = state.clone();
        let initial_cipher = initial_cipher.clone();
        Rc::new(move || {
            let snapshot = state.borrow().clone();
            db::save_database_settings(&snapshot.to_db_settings())?;
            if snapshot.outer_cipher != initial_cipher.0 || snapshot.inner_cipher != initial_cipher.1
            {
                db::set_cipher_settings(&snapshot.outer_cipher, &snapshot.inner_cipher)?;
            }
            let mut cfg = config::load();
            cfg.auto_save = snapshot.autosave;
            cfg.auto_save_delay_min = snapshot.autosave_delay;
            config::save(&cfg)?;
            Ok(())
        })
    };

    {
        let save_now = save_now.clone();
        let toast_overlay = toast_overlay.clone();
        let parent_window = parent_window.clone();
        let state = state.clone();
        let baseline = baseline.clone();
        apply.connect_clicked(move |_| match save_now() {
            Ok(()) => {
                *baseline.borrow_mut() = state.borrow().clone();
                toast_overlay.add_toast(adw::Toast::new(crate::i18n::tr("Saved Settings")));
            }
            Err(error) => show_error(&parent_window, crate::i18n::tr("Unable to save"), &error),
        });
    }
    {
        let on_close = on_close.clone();
        cancel.connect_clicked(move |_| on_close());
    }

    // Watch the shared state and reveal the header actions only while it
    // differs from the last saved snapshot. The weak reference stops the
    // timer as soon as the page is closed and its widgets are destroyed.
    {
        let state = state.clone();
        let baseline = baseline.clone();
        let actions_weak = actions.downgrade();
        let apply = apply.clone();
        let cancel = cancel.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            if actions_weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            let dirty = *state.borrow() != *baseline.borrow();
            apply.set_visible(dirty);
            cancel.set_visible(dirty);
            glib::ControlFlow::Continue
        });
    }

    let initial_index = page_meta()
        .iter()
        .position(|(name, _, _)| *name == initial)
        .unwrap_or(0);
    stack.set_visible_child_name(page_meta()[initial_index].0);
    if let Some(row) = sidebar.row_at_index(initial_index as i32) {
        sidebar.select_row(Some(&row));
    }

    toast_overlay.upcast()
}

// ---------------------------------------------------------------------------
// Shared widget helpers
// ---------------------------------------------------------------------------

fn page_box() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    b.add_css_class("entry-editor-page");
    b.set_margin_top(16);
    b.set_margin_bottom(16);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b
}

fn section(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    label.set_margin_top(6);
    label
}

fn form_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(1.0);
    label.set_halign(gtk4::Align::End);
    // A maximum, not a fixed width: the label keeps its measure on wide pages
    // but shrinks (and ellipsizes) instead of forcing a wide grid on narrow
    // ones.
    label.set_max_width_chars(28);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    label.add_css_class("entry-editor-label");
    label
}

/// Button whose label wraps, for actions with long sentences that would
/// otherwise force the whole page to a wide minimum size.
fn text_button(text: &str) -> gtk4::Button {
    let button = gtk4::Button::new();
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    button.set_child(Some(&label));
    button
}

/// Check button whose label wraps (the built-in label never does).
fn wrap_check(text: &str) -> gtk4::CheckButton {
    let check = gtk4::CheckButton::new();
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_xalign(0.0);
    check.set_child(Some(&label));
    check.update_property(&[gtk4::accessible::Property::Label(text)]);
    check
}

fn spin(min: f64, max: f64, step: f64, value: f64) -> gtk4::SpinButton {
    let spin = gtk4::SpinButton::with_range(min, max, step);
    spin.set_numeric(true);
    spin.set_value(value);
    spin.set_width_chars(5);
    spin
}

fn unit_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("dim-label");
    label
}

fn check_spin(
    parent: &gtk4::Box,
    label: &str,
    active: bool,
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    unit: Option<&str>,
) -> (gtk4::CheckButton, gtk4::SpinButton) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_margin_start(4);
    let check = wrap_check(label);
    check.set_active(active);
    let spin = spin(min, max, step, value);
    spin.set_sensitive(active);
    row.append(&check);
    row.append(&spin);
    if let Some(unit) = unit {
        row.append(&unit_label(unit));
    }
    parent.append(&row);
    {
        let spin = spin.clone();
        check.connect_toggled(move |check| spin.set_sensitive(check.is_active()));
    }
    (check, spin)
}

fn scrolled(child: &impl IsA<gtk4::Widget>, height: i32) -> gtk4::ScrolledWindow {
    let view = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(height)
        .child(child)
        .build();
    view.set_hexpand(true);
    view.set_vexpand(true);
    view
}

fn spacer() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    b.set_vexpand(true);
    b
}

fn color_to_hex(rgba: &gtk4::gdk::RGBA) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgba.red() * 255.0).round() as u8,
        (rgba.green() * 255.0).round() as u8,
        (rgba.blue() * 255.0).round() as u8
    )
}

fn hex_to_rgba(hex: &str) -> gtk4::gdk::RGBA {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() >= 6 {
        let parse = |range: std::ops::Range<usize>| {
            u8::from_str_radix(&hex[range], 16).map(|value| value as f32 / 255.0)
        };
        if let (Ok(red), Ok(green), Ok(blue)) = (parse(0..2), parse(2..4), parse(4..6)) {
            return gtk4::gdk::RGBA::new(red, green, blue, 1.0);
        }
    }
    gtk4::gdk::RGBA::new(0.0, 0.0, 0.0, 0.0)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}...")
    }
}

fn show_error(parent: &gtk4::Window, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("close", crate::i18n::tr("Close"));
    dialog.set_close_response("close");
    dialog.present(Some(parent));
}

// ---------------------------------------------------------------------------
// Page: General
// ---------------------------------------------------------------------------

fn general_page(_window: &gtk4::Window, state: &Rc<RefCell<State>>) -> gtk4::Box {
    let page = page_box();
    let snapshot = state.borrow().clone();

    page.append(&section(crate::i18n::tr("Database Metadata")));

    let metadata = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .margin_start(8)
        .build();

    let name = grid_entry(&metadata, 0, crate::i18n::tr("Database name:"), &snapshot.name);
    {
        let state = state.clone();
        name.connect_changed(move |entry| state.borrow_mut().name = entry.text().to_string());
    }
    let description = grid_entry(
        &metadata,
        1,
        crate::i18n::tr("Database Description:"),
        &snapshot.description,
    );
    {
        let state = state.clone();
        description.connect_changed(move |entry| {
            state.borrow_mut().description = entry.text().to_string()
        });
    }
    let default_username = grid_entry(&metadata, 2, crate::i18n::tr("Default username:"), &snapshot.default_username);
    {
        let state = state.clone();
        default_username.connect_changed(move |entry| {
            state.borrow_mut().default_username = entry.text().to_string()
        });
    }
    page.append(&metadata);

    page.append(&section(crate::i18n::tr("Public Database Metadata")));
    let warning = gtk4::Label::new(Some(
        crate::i18n::tr("Warning: The following settings are not encrypted."),
    ));
    warning.set_xalign(0.0);
    warning.set_margin_start(8);
    warning.add_css_class("caption");
    page.append(&warning);

    let public = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .margin_start(8)
        .build();

    let display_name = grid_entry(&public, 0, crate::i18n::tr("Display name:"), &snapshot.display_name);
    {
        let state = state.clone();
        display_name.connect_changed(move |entry| {
            state.borrow_mut().display_name = entry.text().to_string()
        });
    }

    let color_label = form_label(crate::i18n::tr("Display color:"));
    let color_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let color = gtk4::ColorButton::new();
    color.set_size_request(44, 26);
    if let Some(hex) = &snapshot.color {
        color.set_rgba(&hex_to_rgba(hex));
    }
    let clear_color = gtk4::Button::with_label(crate::i18n::tr("Clear"));
    clear_color.set_sensitive(snapshot.color.is_some());
    color_row.append(&color);
    color_row.append(&clear_color);
    public.attach(&color_label, 0, 1, 1, 1);
    public.attach(&color_row, 1, 1, 1, 1);
    {
        let state = state.clone();
        let clear_color = clear_color.clone();
        color.connect_color_set(move |button| {
            let rgba = button.rgba();
            let new_color = if rgba.alpha() < 0.01 {
                None
            } else {
                Some(color_to_hex(&rgba))
            };
            clear_color.set_sensitive(new_color.is_some());
            state.borrow_mut().color = new_color;
        });
    }
    {
        let state = state.clone();
        let color = color.clone();
        clear_color.connect_clicked(move |button| {
            color.set_rgba(&gtk4::gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
            state.borrow_mut().color = None;
            button.set_sensitive(false);
        });
    }

    let icon_label = form_label(crate::i18n::tr("Display icon:"));
    let icon_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_button = gtk4::Button::new();
    let icon_image = gtk4::Image::from_icon_name(crate::icons::entry_icon(Some(
        snapshot.icon.max(0) as usize,
    )));
    icon_image.set_pixel_size(20);
    icon_button.set_child(Some(&icon_image));
    icon_button.set_tooltip_text(Some(crate::i18n::tr("Choose display icon")));
    let clear_icon = gtk4::Button::with_label(crate::i18n::tr("Clear"));
    clear_icon.set_sensitive(snapshot.icon > 0);
    icon_row.append(&icon_button);
    icon_row.append(&clear_icon);
    public.attach(&icon_label, 0, 2, 1, 1);
    public.attach(&icon_row, 1, 2, 1, 1);
    {
        let state = state.clone();
        let icon_image = icon_image.clone();
        let clear_icon = clear_icon.clone();
        icon_button.connect_clicked(move |button| {
            let window = button.root().and_downcast::<gtk4::Window>();
            let current = state.borrow().icon;
            let state = state.clone();
            let icon_image = icon_image.clone();
            let clear_icon = clear_icon.clone();
            choose_icon(window.as_ref(), current, move |icon| {
                state.borrow_mut().icon = icon;
                icon_image
                    .set_icon_name(Some(crate::icons::entry_icon(Some(icon.max(0) as usize))));
                clear_icon.set_sensitive(icon > 0);
            });
        });
    }
    {
        let state = state.clone();
        let icon_image = icon_image.clone();
        clear_icon.connect_clicked(move |button| {
            state.borrow_mut().icon = 0;
            icon_image.set_icon_name(Some(crate::icons::entry_icon(Some(0))));
            button.set_sensitive(false);
        });
    }
    page.append(&public);

    page.append(&section(crate::i18n::tr("History Settings")));
    let history = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let (limit_items, items_spin) = check_spin(
        &history,
        crate::i18n::tr("Limit the number of items in the history, per entry, to:"),
        snapshot.history_limit_items,
        1.0,
        9999.0,
        1.0,
        snapshot.history_max_items as f64,
        None,
    );
    {
        let state = state.clone();
        limit_items.connect_toggled(move |check| {
            state.borrow_mut().history_limit_items = check.is_active()
        });
    }
    {
        let state = state.clone();
        items_spin.connect_value_changed(move |spin| {
            state.borrow_mut().history_max_items = spin.value() as u32
        });
    }
    let (limit_size, size_spin) = check_spin(
        &history,
        crate::i18n::tr("Limit the total size of history items, per entry, to:"),
        snapshot.history_limit_size,
        1.0,
        9999.0,
        1.0,
        snapshot.history_max_size_mb as f64,
        Some("MB"),
    );
    {
        let state = state.clone();
        limit_size.connect_toggled(move |check| {
            state.borrow_mut().history_limit_size = check.is_active()
        });
    }
    {
        let state = state.clone();
        size_spin.connect_value_changed(move |spin| {
            state.borrow_mut().history_max_size_mb = spin.value() as u32
        });
    }
    let recycle = gtk4::CheckButton::with_label(crate::i18n::tr("Use recycle bin"));
    recycle.set_active(snapshot.recycle_bin);
    recycle.set_margin_start(4);
    {
        let state = state.clone();
        recycle.connect_toggled(move |check| state.borrow_mut().recycle_bin = check.is_active());
    }
    history.append(&recycle);
    page.append(&history);

    page.append(&section(crate::i18n::tr("Database Settings")));
    let database = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let compression = gtk4::CheckButton::with_label(crate::i18n::tr("Enable compression (recommended)"));
    compression.set_active(snapshot.compression);
    compression.set_margin_start(4);
    {
        let state = state.clone();
        compression.connect_toggled(move |check| {
            state.borrow_mut().compression = check.is_active()
        });
    }
    database.append(&compression);
    let (autosave, delay) = check_spin(
        &database,
        crate::i18n::tr("Autosave delay"),
        snapshot.autosave,
        1.0,
        999.0,
        1.0,
        snapshot.autosave_delay as f64,
        Some("min"),
    );
    {
        let state = state.clone();
        autosave.connect_toggled(move |check| state.borrow_mut().autosave = check.is_active());
    }
    {
        let state = state.clone();
        delay.connect_value_changed(move |spin| {
            state.borrow_mut().autosave_delay = spin.value() as u32
        });
    }
    page.append(&database);

    page
}

fn grid_entry(grid: &gtk4::Grid, row: i32, label: &str, value: &str) -> gtk4::Entry {
    let name = form_label(label);
    let entry = gtk4::Entry::new();
    entry.set_text(value);
    entry.set_hexpand(true);
    grid.attach(&name, 0, row, 1, 1);
    grid.attach(&entry, 1, row, 1, 1);
    entry
}

fn choose_icon(
    parent: Option<&gtk4::Window>,
    current: i32,
    on_pick: impl Fn(i32) + 'static,
) {
    let dialog = gtk4::Window::builder()
        .title(crate::i18n::tr("Display Icon"))
        .default_width(620)
        .default_height(460)
        .modal(true)
        .build();
    if let Some(parent) = parent {
        dialog.set_transient_for(Some(parent));
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let flow = gtk4::FlowBox::new();
    flow.set_selection_mode(gtk4::SelectionMode::None);
    flow.set_max_children_per_line(24);
    flow.set_min_children_per_line(1);
    flow.set_column_spacing(3);
    flow.set_row_spacing(3);
    flow.set_homogeneous(true);
    flow.set_margin_top(10);
    flow.set_margin_bottom(10);
    flow.set_margin_start(10);
    flow.set_margin_end(10);
    flow.add_css_class("entry-editor-icon-flow");

    let on_pick = Rc::new(on_pick);
    for icon in 0..69usize {
        let button = gtk4::ToggleButton::new();
        button.add_css_class("entry-editor-icon-button");
        button.set_tooltip_text(Some(&crate::i18n::tr_fmt("Icon {}", &[(icon + 1).to_string()])));
        button.set_child(Some(&image_for_icon(icon)));
        button.set_active(icon as i32 == current);
        let dialog = dialog.clone();
        let on_pick = on_pick.clone();
        button.connect_clicked(move |button| {
            if button.is_active() {
                on_pick(icon as i32);
                dialog.close();
            }
        });
        flow.append(&button);
    }

    root.append(&scrolled(&flow, 360));
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    buttons.set_margin_top(8);
    buttons.set_margin_bottom(10);
    buttons.set_margin_end(12);
    let close = gtk4::Button::with_label(crate::i18n::tr("Cancel"));
    {
        let dialog = dialog.clone();
        close.connect_clicked(move |_| dialog.close());
    }
    buttons.append(&close);
    root.append(&buttons);
    dialog.set_child(Some(&root));
    dialog.present();
}

fn image_for_icon(icon: usize) -> gtk4::Image {
    let image = gtk4::Image::from_icon_name(crate::icons::entry_icon(Some(icon)));
    image.set_pixel_size(22);
    image
}

// ---------------------------------------------------------------------------
// Page: Security
// ---------------------------------------------------------------------------

fn security_page(
    window: &gtk4::Window,
    state: &Rc<RefCell<State>>,
    toast: &adw::ToastOverlay,
    cipher: &db::CipherInfo,
) -> gtk4::Box {
    let page = page_box();
    // libadwaita view switcher instead of a GtkNotebook: the tab labels stay
    // compact and the switch controls follow the platform style.
    let security_stack = adw::ViewStack::new();
    security_stack.set_vexpand(true);

    // Credentials -----------------------------------------------------
    let credentials = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    credentials.set_margin_top(14);
    credentials.set_margin_bottom(14);
    credentials.set_margin_start(2);
    credentials.set_margin_end(2);

    let password_heading = gtk4::Label::new(Some(crate::i18n::tr("Password")));
    password_heading.set_xalign(0.0);
    password_heading.add_css_class("heading");
    credentials.append(&password_heading);

    let password_state = gtk4::Label::new(Some(if db::has_password() {
        crate::i18n::tr("Password set, click to change or remove")
    } else {
        crate::i18n::tr("No password set — click to add one")
    }));
    password_state.set_xalign(0.0);
    password_state.add_css_class("caption");
    credentials.append(&password_state);

    let password_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let change = gtk4::Button::with_label(crate::i18n::tr("Change password"));
    change.set_hexpand(true);
    let remove = gtk4::Button::with_label(crate::i18n::tr("Remove password"));
    remove.set_hexpand(true);
    remove.set_sensitive(db::has_password());
    password_row.append(&change);
    password_row.append(&remove);
    credentials.append(&password_row);

    let extra = gtk4::Button::with_label(crate::i18n::tr("Add extra protection..."));
    extra.set_hexpand(true);
    credentials.append(&extra);

    {
        let window = window.clone();
        let toast = toast.clone();
        let password_state = password_state.clone();
        let remove = remove.clone();
        change.connect_clicked(move |_| {
            prompt_password(
                &window,
                crate::i18n::tr("Change password"),
                crate::i18n::tr("Enter the new database master password."),
                {
                    let window = window.clone();
                    let toast = toast.clone();
                    let password_state = password_state.clone();
                    let remove = remove.clone();
                    move |password| {
                        if password.is_empty() {
                            show_error(&window, crate::i18n::tr("Change password"), crate::i18n::tr("The password cannot be empty. Use \"Remove password\" to open the database without a password."));
                            return;
                        }
                        match db::change_password(password) {
                            Ok(()) => {
                                toast.add_toast(adw::Toast::new(crate::i18n::tr("Password changed")));
                                password_state.set_text(crate::i18n::tr("Password set, click to change or remove"));
                                remove.set_sensitive(true);
                            }
                            Err(error) => {
                                show_error(&window, crate::i18n::tr("Unable to change password"), &error)
                            }
                        }
                    }
                },
            );
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        let password_state = password_state.clone();
        let remove_button = remove.clone();
        remove.connect_clicked(move |_| {
            let dialog = adw::AlertDialog::builder()
                .heading(crate::i18n::tr("Remove password"))
                .body(
                    crate::i18n::tr("The database can be opened without a password. Do you really want to remove the master password?"),
                )
                .build();
            dialog.add_response("cancel", crate::i18n::tr("Cancel"));
            dialog.add_response("remove", crate::i18n::tr("Remove"));
            dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let window = window.clone();
            let response_window = window.clone();
            let toast = toast.clone();
            let password_state = password_state.clone();
            let remove_button = remove_button.clone();
            dialog.connect_response(Some("remove"), move |dialog, _| {
                match db::change_password(String::new()) {
                    Ok(()) => {
                        toast.add_toast(adw::Toast::new(crate::i18n::tr("Password removed")));
                        password_state.set_text(crate::i18n::tr("No password set — click to add one"));
                        remove_button.set_sensitive(false);
                    }
                    Err(error) => {
                        show_error(&response_window, crate::i18n::tr("Unable to remove password"), &error)
                    }
                }
                dialog.close();
            });
            dialog.present(Some(&window));
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        extra.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder()
                .title(crate::i18n::tr("Select key file"))
                .build();
            let window = window.clone();
            let response_window = window.clone();
            let toast = toast.clone();
            dialog.open(
                Some(&window),
                None::<&gio::Cancellable>,
                move |result| {
                    let Ok(file) = result else { return };
                    let Some(path) = file.path() else { return };
                    match db::add_keyfile(path) {
                        Ok(()) => toast.add_toast(adw::Toast::new(
                            crate::i18n::tr("Key file added — provide it when opening the database"),
                        )),
                        Err(error) => {
                            show_error(&response_window, crate::i18n::tr("Unable to add protection"), &error)
                        }
                    }
                },
            );
        });
    }

    security_stack.add_titled_with_icon(
        &credentials,
        Some("credentials"),
        crate::i18n::tr("Credentials"),
        "dialog-password-symbolic",
    );

    // Cipher settings --------------------------------------------------
    let cipher_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    cipher_box.set_margin_top(14);
    cipher_box.set_margin_bottom(14);
    cipher_box.set_margin_start(2);
    cipher_box.set_margin_end(2);

    let cipher_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .build();

    let outer = gtk4::DropDown::from_strings(&["AES-256", "Twofish", "ChaCha20"]);
    outer.set_selected(match cipher.outer.as_str() {
        "Twofish" => 1,
        "ChaCha20" => 2,
        _ => 0,
    });
    let inner = gtk4::DropDown::from_strings(&["ChaCha20", "Salsa20", crate::i18n::tr("None")]);
    inner.set_selected(match cipher.inner.as_str() {
        "Salsa20" => 1,
        "None" => 2,
        _ => 0,
    });
    let outer_label = gtk4::Label::new(Some(crate::i18n::tr("External cipher:")));
    outer_label.set_xalign(1.0);
    let inner_label = gtk4::Label::new(Some(crate::i18n::tr("Internal cipher:")));
    inner_label.set_xalign(1.0);
    cipher_grid.attach(&outer_label, 0, 0, 1, 1);
    cipher_grid.attach(&outer, 1, 0, 1, 1);
    cipher_grid.attach(&inner_label, 0, 1, 1, 1);
    cipher_grid.attach(&inner, 1, 1, 1, 1);

    let kdf_label = gtk4::Label::new(Some(crate::i18n::tr("Key Derivation:")));
    kdf_label.set_xalign(1.0);
    let kdf_value = gtk4::Label::new(Some(&cipher.kdf));
    kdf_value.set_xalign(0.0);
    kdf_value.set_wrap(true);
    cipher_grid.attach(&kdf_label, 0, 2, 1, 1);
    cipher_grid.attach(&kdf_value, 1, 2, 1, 1);

    let version_label = gtk4::Label::new(Some(crate::i18n::tr("Database version:")));
    version_label.set_xalign(1.0);
    let version_value = gtk4::Label::new(Some(&cipher.version));
    version_value.set_xalign(0.0);
    cipher_grid.attach(&version_label, 0, 3, 1, 1);
    cipher_grid.attach(&version_value, 1, 3, 1, 1);

    cipher_box.append(&cipher_grid);
    let note = gtk4::Label::new(Some(
        crate::i18n::tr("The selected ciphers will be applied when saving the database."),
    ));
    note.set_xalign(0.0);
    note.set_wrap(true);
    note.add_css_class("caption");
    cipher_box.append(&note);

    {
        let state = state.clone();
        outer.connect_selected_notify(move |dropdown| {
            let value = match dropdown.selected() {
                1 => "Twofish",
                2 => "ChaCha20",
                _ => "AES-256",
            };
            state.borrow_mut().outer_cipher = value.to_string();
        });
    }
    {
        let state = state.clone();
        inner.connect_selected_notify(move |dropdown| {
            let value = match dropdown.selected() {
                1 => "Salsa20",
                2 => crate::i18n::tr("None"),
                _ => "ChaCha20",
            };
            state.borrow_mut().inner_cipher = value.to_string();
        });
    }

    security_stack.add_titled_with_icon(
        &cipher_box,
        Some("cipher"),
        crate::i18n::tr("Cipher"),
        "channel-secure-symbolic",
    );

    let switcher = adw::ViewSwitcher::new();
    switcher.set_stack(Some(&security_stack));
    // Wide keeps the icon plus label visible; the labels are short enough to
    // fit the narrowest supported width.
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    switcher.set_margin_top(4);
    page.append(&switcher);
    page.append(&security_stack);
    page
}

fn prompt_password(
    parent: &gtk4::Window,
    heading: &str,
    body: &str,
    on_ok: impl Fn(String) + 'static,
) {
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
    let dialog_clone = dialog.clone();
    let entry_clone = entry.clone();
    dialog.connect_response(Some("ok"), move |_, _| {
        on_ok(entry_clone.text().to_string());
        dialog_clone.close();
    });
    dialog.present(Some(parent));
}

// ---------------------------------------------------------------------------
// Page: Browser Integration
// ---------------------------------------------------------------------------

fn browser_page(window: &gtk4::Window, toast: &adw::ToastOverlay) -> gtk4::Box {
    let page = page_box();
    page.append(&section(crate::i18n::tr("KeepassGTK-Browser Settings")));

    let buttons = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .build();
    let disconnect = text_button(crate::i18n::tr("Disconnect all browsers"));
    let forget = text_button(crate::i18n::tr("Forget all site-specific settings in entries"));
    let convert = text_button(crate::i18n::tr("Convert KeePassHTTP data"));
    let update_root = text_button(crate::i18n::tr("Update Database Root Group ID"));
    for button in [&disconnect, &forget, &convert, &update_root] {
        button.set_hexpand(true);
        button.set_halign(gtk4::Align::Fill);
    }
    buttons.attach(&disconnect, 0, 0, 1, 1);
    buttons.attach(&forget, 1, 0, 1, 1);
    buttons.attach(&convert, 0, 1, 1, 1);
    buttons.attach(&update_root, 1, 1, 1, 1);
    page.append(&buttons);

    page.append(&section(crate::i18n::tr("Keys saved")));

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("entry-editor-list-header");
    let key_header = gtk4::Label::new(Some(crate::i18n::tr("Key")));
    key_header.set_xalign(0.0);
    key_header.set_width_chars(18);
    key_header.set_margin_end(8);
    key_header.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let value_header = gtk4::Label::new(Some(crate::i18n::tr("Value")));
    value_header.set_xalign(0.0);
    value_header.set_width_chars(18);
    value_header.set_margin_end(8);
    value_header.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let created_header = gtk4::Label::new(Some(crate::i18n::tr("Created")));
    created_header.set_xalign(0.0);
    created_header.set_width_chars(14);
    created_header.set_hexpand(true);
    header.append(&key_header);
    header.append(&value_header);
    header.append(&created_header);

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.add_css_class("entry-editor-list");
    fill_browser_keys(&list);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list_box.add_css_class("card");
    list_box.set_vexpand(true);
    list_box.set_hexpand(true);
    list_box.append(&header);
    list_box.append(&scrolled(&list, 260));

    let side = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let remove = gtk4::Button::with_label(crate::i18n::tr("Remove"));
    remove.set_halign(gtk4::Align::Fill);
    remove.set_sensitive(false);
    side.append(&remove);
    side.append(&spacer());

    let area = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    area.set_vexpand(true);
    area.append(&crate::gui::page::hscrollable(&list_box));
    area.append(&side);
    page.append(&area);

    let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    {
        let selected = selected.clone();
        let remove = remove.clone();
        list.connect_row_selected(move |_, row| {
            selected.set(row.map(|row| row.index() as usize));
            remove.set_sensitive(row.is_some());
        });
    }
    {
        let toast = toast.clone();
        let list = list.clone();
        disconnect.connect_clicked(move |_| {
            crate::browser::disconnect_all_clients();
            match db::clear_browser_keys() {
                Ok(()) => {
                    fill_browser_keys(&list);
                    toast.add_toast(adw::Toast::new(crate::i18n::tr("Disconnected browsers")));
                }
                Err(error) => {
                    if let Some(window) = list.root().and_downcast::<gtk4::Window>() {
                        show_error(&window, crate::i18n::tr("Unable to disconnect"), &error);
                    }
                }
            }
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        forget.connect_clicked(move |_| {
            let dialog = adw::AlertDialog::builder()
                .heading(crate::i18n::tr("Forget site settings"))
                .body(crate::i18n::tr("Remove all site-specific settings from this database entries?"))
                .build();
            dialog.add_response("cancel", crate::i18n::tr("Cancel"));
            dialog.add_response("forget", crate::i18n::tr("Forget"));
            dialog.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let window = window.clone();
            let response_window = window.clone();
            let toast = toast.clone();
            dialog.connect_response(Some("forget"), move |dialog, _| {
                match db::forget_entry_browser_settings() {
                    Ok(()) => toast.add_toast(adw::Toast::new(
                        crate::i18n::tr("Removed site-specific settings"),
                    )),
                    Err(error) => {
                        show_error(&response_window, crate::i18n::tr("Unable to remove settings"), &error)
                    }
                }
                dialog.close();
            });
            dialog.present(Some(&window));
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        convert.connect_clicked(move |_| {
            let count = db::keepasshttp_entry_count();
            if count == 0 {
                toast.add_toast(adw::Toast::new(crate::i18n::tr("No KeePassHTTP data found")));
                return;
            }
            match db::convert_keepasshttp_data() {
                Ok(converted) => toast.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                    "{} KeePassHTTP field(s) converted",
                    &[converted.to_string()],
                ))),
                Err(error) => show_error(&window, crate::i18n::tr("Unable to convert"), &error),
            }
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        update_root.connect_clicked(move |_| {
            let dialog = adw::AlertDialog::builder()
                .heading(crate::i18n::tr("Update Root Group ID"))
                .body(crate::i18n::tr("This changes the hash used by the browser integration. Connected browsers will need to be associated again."))
                .build();
            dialog.add_response("cancel", crate::i18n::tr("Cancel"));
            dialog.add_response("update", crate::i18n::tr("Update"));
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let window = window.clone();
            let response_window = window.clone();
            let toast = toast.clone();
            dialog.connect_response(Some("update"), move |dialog, _| {
                match db::update_root_uuid() {
                    Ok(_) => toast.add_toast(adw::Toast::new(crate::i18n::tr("Updated root group ID"))),
                    Err(error) => {
                        show_error(&response_window, crate::i18n::tr("Unable to update ID"), &error)
                    }
                }
                dialog.close();
            });
            dialog.present(Some(&window));
        });
    }
    {
        let list = list.clone();
        let toast = toast.clone();
        remove.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            let keys = db::browser_keys();
            let Some(key) = keys.get(index) else { return };
            match db::remove_browser_keys(std::slice::from_ref(&key.id)) {
                Ok(()) => {
                    selected.set(None);
                    fill_browser_keys(&list);
                    toast.add_toast(adw::Toast::new(crate::i18n::tr("Key removed")));
                }
                Err(error) => {
                    if let Some(window) = list.root().and_downcast::<gtk4::Window>() {
                        show_error(&window, crate::i18n::tr("Unable to remove key"), &error);
                    }
                }
            }
        });
    }

    page
}

fn fill_browser_keys(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for key in db::browser_keys() {
        let row = gtk4::ListBoxRow::new();
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        line.set_margin_top(5);
        line.set_margin_bottom(5);
        line.set_margin_start(8);
        line.set_margin_end(8);
        let name = gtk4::Label::new(Some(&key.id));
        name.set_xalign(0.0);
        name.set_width_chars(18);
        name.set_margin_end(8);
        name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        name.set_tooltip_text(Some(&key.id));
        let value = gtk4::Label::new(Some(&truncate(&key.key, 14)));
        value.set_xalign(0.0);
        value.set_width_chars(18);
        value.set_margin_end(8);
        value.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        value.set_tooltip_text(Some(&key.key));
        let created = gtk4::Label::new(Some(&key.created));
        created.set_xalign(0.0);
        created.set_width_chars(14);
        created.set_hexpand(true);
        line.append(&name);
        line.append(&value);
        line.append(&created);
        row.set_child(Some(&line));
        list.append(&row);
    }
}

// ---------------------------------------------------------------------------
// Page: KeeShare
// ---------------------------------------------------------------------------

fn keeshare_page() -> gtk4::Box {
    let page = page_box();
    page.append(&section(crate::i18n::tr("Sharing")));

    // Five columns cannot stay readable at the narrowest window width, so the
    // table keeps its natural column widths and scrolls horizontally instead of
    // squeezing every label into a few characters.
    let columns: [(&str, i32, bool); 5] = [
        (crate::i18n::tr("Breadcrumb"), 18, true),
        (crate::i18n::tr("Type"), 10, false),
        (crate::i18n::tr("Path"), 18, true),
        (crate::i18n::tr("Last Signatory"), 16, false),
        (crate::i18n::tr("Certificates"), 14, false),
    ];

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("entry-editor-list-header");
    for (text, width, expand) in columns {
        let label = gtk4::Label::new(Some(text));
        label.set_xalign(0.0);
        label.set_hexpand(expand);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        label.set_width_chars(width);
        label.set_margin_end(8);
        header.append(&label);
    }

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.add_css_class("entry-editor-list");
    for share in db::shares() {
        let row = gtk4::ListBoxRow::new();
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        line.set_margin_top(5);
        line.set_margin_bottom(5);
        line.set_margin_start(8);
        line.set_margin_end(8);
        let values = [
            share.breadcrumb,
            share.kind,
            share.path,
            share.signer,
            share.certificates,
        ];
        for ((_, width, expand), text) in columns.iter().zip(values) {
            let label = gtk4::Label::new(Some(&text));
            label.set_xalign(0.0);
            label.set_hexpand(*expand);
            label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            label.set_width_chars(*width);
            label.set_margin_end(8);
            label.set_tooltip_text(Some(&text));
            line.append(&label);
        }
        row.set_child(Some(&line));
        list.append(&row);
    }

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list_box.add_css_class("card");
    list_box.set_vexpand(true);
    list_box.append(&header);
    list_box.append(&scrolled(&list, 150));
    page.append(&crate::gui::page::hscrollable(&list_box));
    page
}

// ---------------------------------------------------------------------------
// Page: Secret Service Integration
// ---------------------------------------------------------------------------

fn secret_service_page(
    _window: &gtk4::Window,
    state: &Rc<RefCell<State>>,
    service_enabled: bool,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    page.add_css_class("entry-editor-page");
    page.set_margin_top(0);
    page.set_margin_bottom(16);
    page.set_margin_start(0);
    page.set_margin_end(0);

    if !service_enabled {
        let banner = gtk4::Label::new(Some(
            crate::i18n::tr("Enable Secret Service to access these settings."),
        ));
        banner.set_xalign(0.0);
        banner.add_css_class("db-settings-warning");
        page.append(&banner);
    }

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.set_margin_top(6);
    content.set_margin_start(16);
    content.set_margin_end(16);

    content.append(&section(crate::i18n::tr("Exposed Entries")));
    let none = wrap_check(crate::i18n::tr("Do not display this database"));
    let expose = wrap_check(crate::i18n::tr("Show entries from this group:"));
    expose.set_group(Some(&none));
    let snapshot = state.borrow().clone();
    if snapshot.secret_service_enabled {
        expose.set_active(true);
    } else {
        none.set_active(true);
    }

    content.append(&none);
    content.append(&expose);

    let store = gtk4::TreeStore::new(&[
        glib::Type::STRING,
        glib::Type::STRING,
        glib::Type::STRING,
    ]);
    if let Some(root) = db::group_tree() {
        add_group_row(&store, None, &root, "", true);
    }
    let view = gtk4::TreeView::with_model(&store);
    view.set_headers_visible(false);
    view.set_enable_tree_lines(false);
    view.set_sensitive(snapshot.secret_service_enabled);
    let icon_col = gtk4::TreeViewColumn::new();
    let icon_cell = gtk4::CellRendererPixbuf::new();
    icon_col.pack_start(&icon_cell, false);
    icon_col.add_attribute(&icon_cell, "icon-name", 2);
    view.append_column(&icon_col);
    let text_col = gtk4::TreeViewColumn::new();
    let text_cell = gtk4::CellRendererText::new();
    text_col.pack_start(&text_cell, true);
    text_col.add_attribute(&text_cell, "text", 1);
    text_col.set_expand(true);
    view.append_column(&text_col);

    if let Some(iter) = find_group_iter(&store, &snapshot.secret_service_group) {
        view.selection().select_iter(&iter);
        let path = store.path(&iter);
        view.scroll_to_cell(Some(&path), None::<&gtk4::TreeViewColumn>, false, 0.0, 0.0);
    }
    view.expand_all();

    let tree_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(170)
        .child(&view)
        .build();
    tree_scroll.set_hexpand(true);
    tree_scroll.add_css_class("card");
    tree_scroll.set_margin_top(2);
    content.append(&tree_scroll);
    page.append(&content);

    {
        let state = state.clone();
        let view = view.clone();
        none.connect_toggled(move |check| {
            if check.is_active() {
                state.borrow_mut().secret_service_enabled = false;
                view.set_sensitive(false);
            }
        });
    }
    {
        let state = state.clone();
        let view = view.clone();
        expose.connect_toggled(move |check| {
            if check.is_active() {
                state.borrow_mut().secret_service_enabled = true;
                view.set_sensitive(true);
            }
        });
    }
    {
        let state = state.clone();
        view.connect_cursor_changed(move |view| {
            if let Some((model, iter)) = view.selection().selected() {
                let path: String = model.get(&iter, 0);
                state.borrow_mut().secret_service_group = path;
            }
        });
    }
    page
}

fn add_group_row(
    store: &gtk4::TreeStore,
    parent: Option<&gtk4::TreeIter>,
    node: &db::GroupNode,
    path: &str,
    root: bool,
) -> gtk4::TreeIter {
    let label = if root { crate::i18n::tr("Root") } else { node.name.as_str() };
    let iter = store.insert_with_values(
        parent,
        None,
        &[
            (0, &path.to_value()),
            (1, &label.to_value()),
            (2, &"folder-symbolic".to_value()),
        ],
    );
    for child in &node.children {
        let child_path = if path.is_empty() {
            child.name.clone()
        } else {
            format!("{path}/{}", child.name)
        };
        add_group_row(store, Some(&iter), child, &child_path, false);
    }
    iter
}

fn find_group_iter(store: &gtk4::TreeStore, path: &str) -> Option<gtk4::TreeIter> {
    fn walk(store: &gtk4::TreeStore, parent: Option<&gtk4::TreeIter>, path: &str) -> Option<gtk4::TreeIter> {
        let mut iter = store.iter_children(parent)?;
        loop {
            let value: String = store.get(&iter, 0);
            if value == path {
                return Some(iter);
            }
            if let Some(found) = walk(store, Some(&iter), path) {
                return Some(found);
            }
            if !store.iter_next(&mut iter) {
                break;
            }
        }
        None
    }
    walk(store, None, path)
}

// ---------------------------------------------------------------------------
// Page: Maintenance
// ---------------------------------------------------------------------------

fn maintenance_page(window: &gtk4::Window, toast: &adw::ToastOverlay) -> gtk4::Box {
    let page = page_box();
    page.append(&section(crate::i18n::tr("Manage custom icons")));

    let flow = gtk4::FlowBox::new();
    flow.set_selection_mode(gtk4::SelectionMode::None);
    flow.set_max_children_per_line(30);
    flow.set_min_children_per_line(1);
    flow.set_column_spacing(2);
    flow.set_row_spacing(2);
    flow.set_homogeneous(true);
    flow.set_margin_top(6);
    flow.set_margin_bottom(6);
    flow.set_margin_start(6);
    flow.set_margin_end(6);
    flow.add_css_class("entry-editor-icon-flow");
    page.append(&scrolled(&flow, 320));

    let buttons = gtk4::Grid::builder()
        .column_spacing(8)
        .column_homogeneous(true)
        .build();
    let delete = text_button(crate::i18n::tr("Delete selected icons"));
    delete.set_hexpand(true);
    delete.set_halign(gtk4::Align::Fill);
    delete.set_sensitive(false);
    let prune = text_button(crate::i18n::tr("Remove unused icons"));
    prune.set_hexpand(true);
    prune.set_halign(gtk4::Align::Fill);
    buttons.attach(&delete, 0, 0, 1, 1);
    buttons.attach(&prune, 1, 0, 1, 1);
    page.append(&buttons);

    let selected: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let refresh: Rc<dyn Fn()> = {
        let flow = flow.clone();
        let selected = selected.clone();
        let delete = delete.clone();
        Rc::new(move || {
            while let Some(child) = flow.first_child() {
                flow.remove(&child);
            }
            selected.borrow_mut().clear();
            delete.set_sensitive(false);
            for (index, data, used) in db::custom_icon_usage() {
                let button = gtk4::ToggleButton::new();
                button.add_css_class("entry-editor-icon-button");
                button.set_tooltip_text(Some(&crate::i18n::tr_fmt(
                    "Custom icon {} — {} entry/entries",
                    &[(index + 1).to_string(), used.to_string()],
                )));
                button.set_child(Some(&icon_image(&data)));
                {
                    let selected = selected.clone();
                    let delete = delete.clone();
                    button.connect_toggled(move |button| {
                        let mut list = selected.borrow_mut();
                        if button.is_active() {
                            if !list.contains(&index) {
                                list.push(index);
                            }
                        } else {
                            list.retain(|candidate| *candidate != index);
                        }
                        delete.set_sensitive(!list.is_empty());
                    });
                }
                flow.append(&button);
            }
        })
    };
    *refresh_slot.borrow_mut() = Some(refresh.clone());
    refresh();

    {
        let window = window.clone();
        let toast = toast.clone();
        let refresh_slot = refresh_slot.clone();
        let selected = selected.clone();
        delete.connect_clicked(move |_| {
            let indices = selected.borrow().clone();
            if indices.is_empty() {
                return;
            }
            match db::remove_custom_icons(&indices) {
                Ok(count) => {
                    if let Some(refresh) = refresh_slot.borrow().clone() {
                        refresh();
                    }
                    toast.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                        "{} icon(s) removed",
                        &[count.to_string()],
                    )));
                }
                Err(error) => show_error(&window, crate::i18n::tr("Unable to remove icons"), &error),
            }
        });
    }
    {
        let window = window.clone();
        let toast = toast.clone();
        let refresh_slot = refresh_slot.clone();
        prune.connect_clicked(move |_| match db::remove_unused_custom_icons() {
            Ok(count) => {
                if let Some(refresh) = refresh_slot.borrow().clone() {
                    refresh();
                }
                toast.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                    "{} unused icon(s) removed",
                    &[count.to_string()],
                )));
            }
            Err(error) => {
                show_error(&window, crate::i18n::tr("Unable to remove icons"), &error)
            }
        });
    }

    page
}

fn icon_image(data: &[u8]) -> gtk4::Widget {
    crate::icons::favicon_widget(data)
}

