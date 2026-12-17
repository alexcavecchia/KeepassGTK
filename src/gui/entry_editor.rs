//! Full entry editor, modeled on the KeePassXC entry dialog.
//!
//! The editor keeps a single [`db::EntryEdit`] in shared state. Every widget
//! writes straight into that state, so the Apply button only has to clone
//! it and hand it to [`crate::core::db::save_entry_edit`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::core::db;
use crate::core::password_rules::{self, PasswordRules};

/// Shared editor state with a dirty flag. Every widget writes through
/// [`EditorState::borrow_mut`], so a single flag tracks whether anything
/// differs from the last loaded/saved snapshot without instrumenting every
/// callback individually.
struct EditorState {
    inner: RefCell<db::EntryEdit>,
    dirty: Cell<bool>,
}

impl EditorState {
    fn new(edit: db::EntryEdit) -> Self {
        Self {
            inner: RefCell::new(edit),
            dirty: Cell::new(false),
        }
    }

    fn borrow(&self) -> std::cell::Ref<'_, db::EntryEdit> {
        self.inner.borrow()
    }

    fn borrow_mut(&self) -> std::cell::RefMut<'_, db::EntryEdit> {
        self.dirty.set(true);
        self.inner.borrow_mut()
    }

    fn is_dirty(&self) -> bool {
        self.dirty.get()
    }

    fn mark_clean(&self) {
        self.dirty.set(false);
    }
}

/// Build the entry editor as an embedded page: the former sidebar tabs become
/// collapsible sections stacked in a single scrollable page. The Apply, Cancel
/// and OK buttons are placed in the content header bar by the caller and only
/// shown while the editor differs from its last saved snapshot. The caller
/// swaps the returned widget into its content pane.
pub fn build_embedded<F, C, W>(
    parent: &W,
    header_actions: &gtk4::Box,
    edit: db::EntryEdit,
    on_save: F,
    on_cancel: C,
) -> gtk4::Widget
where
    W: IsA<gtk4::Window>,
    F: Fn(db::EntryEdit) -> Result<String, String> + 'static,
    C: Fn() + 'static,
{
    let parent = parent.upcast_ref::<gtk4::Window>();
    let state: Rc<EditorState> = Rc::new(EditorState::new(edit));

    // Page builders -----------------------------------------------------
    let refresh_icons: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let custom_radio_slot: Rc<RefCell<Option<gtk4::CheckButton>>> = Rc::new(RefCell::new(None));

    // The editor is an AdwPreferencesPage, mirroring GNOME Secrets: one card
    // per AdwPreferencesGroup and AdwEntryRow/AdwPasswordEntryRow rows.
    let page = adw::PreferencesPage::new();
    page.set_vexpand(true);
    page.add_css_class("entry-editor-preferences");

    for group in page_entry(parent, &state, &refresh_icons, &custom_radio_slot) {
        page.add(&group);
    }

    // Icon picker is a first-class group, like in Secrets.
    page.add(&wrap_in_group(
        crate::i18n::tr("Icon"),
        &page_icon(parent, &state, &refresh_icons, &custom_radio_slot),
    ));

    // Remaining sections keep their original content and order, only wrapped
    // in AdwPreferencesGroup cards.
    for group in page_advanced(parent, &state) {
        page.add(&group);
    }

    for (title, child) in [
        (crate::i18n::tr("Auto-Type"), page_autotype(&state).upcast::<gtk4::Widget>()),
        (crate::i18n::tr("Browser integration"), page_browser(parent, &state).upcast()),
        (crate::i18n::tr("Properties"), page_properties(&state).upcast()),
    ] {
        page.add(&wrap_in_group(title, &child));
    }

    // ------------------------------------------------------------------
    // Header actions
    // ------------------------------------------------------------------
    // A new editor replaces any actions left by the previous one.
    while let Some(child) = header_actions.first_child() {
        header_actions.remove(&child);
    }
    let cancel = gtk4::Button::with_label(crate::i18n::tr("Cancel"));
    let apply = gtk4::Button::with_label(crate::i18n::tr("Apply"));
    apply.add_css_class("suggested-action");
    header_actions.append(&cancel);
    header_actions.append(&apply);
    for button in [&cancel, &apply] {
        button.set_visible(false);
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.set_vexpand(true);
    root.append(&page);

    // Save wiring --------------------------------------------------------
    let on_save: Rc<dyn Fn(db::EntryEdit) -> Result<String, String>> = Rc::new(on_save);
    let save_now: Rc<dyn Fn() -> Result<String, String>> = {
        let state = state.clone();
        let on_save = on_save.clone();
        Rc::new(move || {
            let mut edit = state.borrow().clone();
            edit.expiry = normalize_expiry(&edit.expiry);
            if edit.custom_icon_new.is_some() || edit.custom_icon_index.is_some() {
                edit.icon_id = None;
                edit.icon_name = None;
            } else if edit.icon_name.is_some() {
                edit.icon_id = None;
            } else {
                edit.icon_id = Some(edit.icon_id.unwrap_or(0));
            }
            let had_new_icon = edit.custom_icon_new.is_some();
            let result = on_save(edit);
            if let Ok(uuid) = &result {
                let mut guard = state.borrow_mut();
                if guard.uuid.is_empty() {
                    guard.uuid = uuid.clone();
                }
                // Persisting a new icon appends it to the database; select it so a
                // second Apply does not add the same image again.
                if had_new_icon {
                    let count = db::custom_icons().len();
                    guard.custom_icon_new = None;
                    guard.custom_icon_index = count.checked_sub(1);
                }
            }
            result
        })
    };
    {
        let save_now = save_now.clone();
        let state = state.clone();
        apply.connect_clicked(move |_| {
            if save_now().is_ok() {
                state.mark_clean();
            }
        });
    }
    {
        let on_cancel = Rc::new(on_cancel);
        cancel.connect_clicked(move |_| on_cancel());
    }

    // The page builders may write defaults into the state while creating the
    // widgets; those are not user changes.
    state.mark_clean();

    // Reveal the header actions as soon as any widget writes to the state.
    // The page is the sentinel: when it is replaced or removed the timer stops.
    {
        let state = state.clone();
        let page_weak = page.downgrade();
        let apply = apply.clone();
        let cancel = cancel.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            if page_weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            let dirty = state.is_dirty();
            apply.set_visible(dirty);
            cancel.set_visible(dirty);
            glib::ControlFlow::Continue
        });
    }

    root.upcast()
}

// ---------------------------------------------------------------------------
// Shared widget helpers
// ---------------------------------------------------------------------------

/// Put a custom widget inside an AdwPreferencesGroup card.
fn wrap_in_group(title: &str, child: &impl IsA<gtk4::Widget>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(title);
    group.add(child);
    group
}

/// Flat button shown at the end of an AdwEntryRow, like Secrets' copy and
/// reveal buttons.
fn suffix_button(icon: &str, tooltip: &str) -> gtk4::Button {
    let button = gtk4::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.add_css_class("entry-editor-field-button");
    button.set_tooltip_text(Some(tooltip));
    button.set_valign(gtk4::Align::Center);
    button.set_focus_on_click(false);
    button
}

fn page_box() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    b.add_css_class("entry-editor-page");
    b
}

fn section(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    label
}

/// libadwaita draws a pencil at the end of every `AdwEntryRow` to advertise
/// that the row is editable. Our rows already look editable, so the icon only
/// wastes space; hide it.
fn hide_edit_icon(row: &impl IsA<gtk4::Widget>) {
    fn walk(widget: &gtk4::Widget) {
        if widget.has_css_class("edit-icon") {
            widget.set_visible(false);
            return;
        }
        let mut child = widget.first_child();
        while let Some(child_widget) = child {
            walk(&child_widget);
            child = child_widget.next_sibling();
        }
    }
    walk(row.upcast_ref());
}

/// Sets the initial visibility of an `AdwPasswordEntryRow`.
///
/// The row does not expose visibility in its public API, but it delegates the
/// editable to a `GtkText`, which does. Flipping it also updates the built-in
/// reveal button through its `notify::visibility` handler.
fn set_row_text_visibility(row: &adw::PasswordEntryRow, visible: bool) {
    if let Some(delegate) = row.delegate() {
        if let Some(text) = delegate.downcast_ref::<gtk4::Text>() {
            text.set_visibility(visible);
        }
    }
}

fn scrolled(child: &impl IsA<gtk4::Widget>, height: i32) -> gtk4::ScrolledWindow {
    let view = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(height)
        .child(child)
        .build();
    view.set_hexpand(true);
    view
}

/// Horizontal row of editor buttons that wraps instead of forcing the page to
/// grow when the window is narrow.
fn button_row() -> adw::WrapBox {
    let row = adw::WrapBox::new();
    row.set_child_spacing(6);
    row.set_line_spacing(6);
    row.set_natural_line_length(320);
    row.add_css_class("entry-editor-button-row");
    row
}

fn buttons_column() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    b.set_size_request(140, -1);
    b
}

/// Wraps a horizontal list + button column so the buttons move below the list
/// once the page gets narrow. Without it the button column would keep the
/// list squeezed to a few pixels on small windows.
fn responsive_area(area: gtk4::Box, buttons: &gtk4::Box) -> adw::BreakpointBin {
    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 620sp")
            .expect("valid breakpoint condition"),
    );
    breakpoint.add_setter(
        &area,
        "orientation",
        Some(&gtk4::Orientation::Vertical.to_value()),
    );
    breakpoint.add_setter(buttons, "width-request", Some(&0i32.to_value()));
    responsive_bin(area, breakpoint)
}

/// Same reflow for areas that only have two columns and no button column.
fn responsive_row(area: gtk4::Box) -> adw::BreakpointBin {
    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 620sp")
            .expect("valid breakpoint condition"),
    );
    breakpoint.add_setter(
        &area,
        "orientation",
        Some(&gtk4::Orientation::Vertical.to_value()),
    );
    responsive_bin(area, breakpoint)
}

/// A `BreakpointBin` with a real minimum height.
///
/// The bin ignores its child's minimum size, and without an explicit
/// height-request it reports zero height: inside an `AdwPreferencesGroup` the
/// whole area then collapses to nothing (GTK logs "does not have a minimum
/// height" / "exceeds AdwBreakpointBin height: … 0 px available"). The child's
/// natural height at the current width is measured after every allocation and
/// fed back to the bin, so the stacked (narrow) and side-by-side (wide)
/// layouts each get the height they actually need.
fn responsive_bin(area: gtk4::Box, breakpoint: adw::Breakpoint) -> adw::BreakpointBin {
    let bin = adw::BreakpointBin::new();
    bin.set_width_request(280);
    bin.set_child(Some(&area));
    bin.add_breakpoint(breakpoint);

    let area_for_size = area.clone();
    let last_width = Rc::new(Cell::new(-1));
    bin.add_tick_callback(move |bin, _| {
        let width = bin.width();
        if width > 0 && last_width.get() != width {
            last_width.set(width);
            let (_, natural, _, _) =
                area_for_size.measure(gtk4::Orientation::Vertical, width);
            if natural > 0 && bin.height_request() != natural {
                bin.set_height_request(natural);
            }
        }
        glib::ControlFlow::Continue
    });
    bin
}

/// Check button whose label wraps. The built-in check label never wraps, so a
/// long sentence would force a wide minimum size on the whole editor page.
fn check_box(label: &str) -> gtk4::CheckButton {
    let check = gtk4::CheckButton::new();
    let text = gtk4::Label::new(Some(label));
    text.set_wrap(true);
    text.set_xalign(0.0);
    check.set_child(Some(&text));
    check.update_property(&[gtk4::accessible::Property::Label(label)]);
    check
}

fn action_button(text: &str) -> gtk4::Button {
    let b = gtk4::Button::with_label(text);
    b.set_halign(gtk4::Align::Fill);
    b
}

fn spacer() -> gtk4::Box {
    let s = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    s.set_vexpand(true);
    s
}

fn flat_entry(text: &str) -> gtk4::Entry {
    let entry = gtk4::Entry::new();
    entry.set_text(text);
    entry.set_hexpand(true);
    entry.add_css_class("flat");
    entry
}

/// A color picker drawn as a filled circle.
///
/// `GtkColorButton` is deprecated and its theme swatch is a rounded square that
/// CSS could not reliably turn into a circle, so the swatch is drawn by hand on
/// a `GtkDrawingArea` and the dialog is `GtkColorDialog` (GTK 4.10+). Returns
/// the button and the shared current color so callers can read it back.
fn color_circle<F>(
    window: &gtk4::Window,
    initial: gtk4::gdk::RGBA,
    on_pick: F,
) -> (gtk4::Button, Rc<RefCell<gtk4::gdk::RGBA>>)
where
    F: Fn(gtk4::gdk::RGBA) + 'static,
{
    let button = gtk4::Button::new();
    button.add_css_class("flat");
    button.add_css_class("color-circle-button");
    button.set_tooltip_text(Some(crate::i18n::tr("Choose color")));
    button.set_valign(gtk4::Align::Center);

    let area = gtk4::DrawingArea::new();
    area.set_content_width(22);
    area.set_content_height(22);
    button.set_child(Some(&area));

    let color = Rc::new(RefCell::new(initial));
    {
        let color = color.clone();
        area.set_draw_func(move |_, cr, width, height| {
            let color = color.borrow();
            let radius = (width.min(height) as f64 / 2.0) - 1.0;
            let (cx, cy) = (width as f64 / 2.0, height as f64 / 2.0);
            cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(
                color.red() as f64,
                color.green() as f64,
                color.blue() as f64,
                1.0,
            );
            let _ = cr.fill_preserve();
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        });
    }

    let on_pick: Rc<dyn Fn(gtk4::gdk::RGBA)> = Rc::new(on_pick);
    {
        let color = color.clone();
        let area = area.clone();
        let window = window.clone();
        button.connect_clicked(move |_| {
            let dialog = gtk4::ColorDialog::new();
            dialog.set_with_alpha(false);
            let dialog_window = window.clone();
            let area = area.clone();
            let color = color.clone();
            let on_pick = on_pick.clone();
            let current = *color.borrow();
            dialog.choose_rgba(
                Some(&dialog_window),
                Some(&current),
                None::<&gio::Cancellable>,
                move |result| {
                    let Ok(chosen) = result else { return };
                    *color.borrow_mut() = chosen;
                    area.queue_draw();
                    on_pick(chosen);
                },
            );
        });
    }

    (button, color)
}

// ---------------------------------------------------------------------------
// Page: Entry
// ---------------------------------------------------------------------------

fn page_entry(
    window: &gtk4::Window,
    state: &Rc<EditorState>,
    refresh_icons: &Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    custom_radio: &Rc<RefCell<Option<gtk4::CheckButton>>>,
) -> Vec<adw::PreferencesGroup> {
    let mut groups: Vec<adw::PreferencesGroup> = Vec::new();

    // Title + URL ------------------------------------------------------
    let basics = adw::PreferencesGroup::new();

    let title = adw::EntryRow::new();
    title.set_title(crate::i18n::tr("Title"));
    title.set_input_purpose(gtk4::InputPurpose::Name);
    title.set_text(&state.borrow().title);
    {
        let state = state.clone();
        title.connect_changed(move |row| state.borrow_mut().title = row.text().to_string());
    }
    hide_edit_icon(&title);
    basics.add(&title);

    let url = adw::EntryRow::new();
    url.set_title(crate::i18n::tr("URL"));
    url.set_text(&state.borrow().url);
    {
        let state = state.clone();
        url.connect_changed(move |row| state.borrow_mut().url = row.text().to_string());
    }

    let open_url = suffix_button("keepassgtk-web-browser-symbolic", crate::i18n::tr("Open URL in browser"));
    {
        let url = url.clone();
        let window = window.clone();
        open_url.connect_clicked(move |_| {
            let target = url.text().trim().to_string();
            if target.is_empty() {
                return;
            }
            let target = if target.contains("://") {
                target
            } else {
                format!("https://{target}")
            };
            let launcher = gtk4::UriLauncher::new(&target);
            launcher.launch(Some(&window), None::<&gio::Cancellable>, |_| {});
        });
    }
    open_url.set_sensitive(!url.text().trim().is_empty());
    {
        let open_url = open_url.clone();
        url.connect_changed(move |row| open_url.set_sensitive(!row.text().trim().is_empty()));
    }
    let copy_url = suffix_button("edit-copy-symbolic", crate::i18n::tr("Copy URL"));
    {
        let url = url.clone();
        copy_url.connect_clicked(move |_| crate::gui::clipboard::copy_text(&url.text(), 30));
    }
    let favicon = suffix_button("document-save-symbolic", crate::i18n::tr("Download favicon"));
    {
        let state = state.clone();
        let window = window.clone();
        let refresh_icons = refresh_icons.clone();
        let custom_radio = custom_radio.clone();
        favicon.connect_clicked(move |_| {
            let target = state.borrow().url.clone();
            let Some(data) = download_favicon(&target) else {
                return;
            };
            {
                let mut edit = state.borrow_mut();
                edit.custom_icon_new = Some(data);
                edit.custom_icon_index = None;
                edit.icon_id = None;
            }
            if let Some(radio) = custom_radio.borrow().as_ref() {
                radio.set_active(true);
            }
            if let Some(refresh) = refresh_icons.borrow().as_ref() {
                refresh();
            }
            show_toast_icon_hint(&window);
        });
    }
    url.add_suffix(&open_url);
    url.add_suffix(&copy_url);
    url.add_suffix(&favicon);
    hide_edit_icon(&url);
    basics.add(&url);
    groups.push(basics);

    // Credentials ------------------------------------------------------
    let credentials = adw::PreferencesGroup::new();

    let username = adw::PasswordEntryRow::new();
    username.set_title(crate::i18n::tr("Username"));
    username.set_text(&state.borrow().username);
    {
        let state = state.clone();
        username.connect_changed(move |row| state.borrow_mut().username = row.text().to_string());
    }
    let copy_user = suffix_button("edit-copy-symbolic", crate::i18n::tr("Copy username"));
    {
        let username = username.clone();
        copy_user.connect_clicked(move |_| crate::gui::clipboard::copy_text(&username.text(), 30));
    }
    username.add_suffix(&copy_user);
    set_row_text_visibility(&username, !crate::core::config::load().hide_usernames);
    hide_edit_icon(&username);
    credentials.add(&username);

    let password = adw::PasswordEntryRow::new();
    password.set_title(crate::i18n::tr("Password"));
    password.set_text(&state.borrow().password);
    let generate = suffix_button("keepassgtk-dice3-symbolic", crate::i18n::tr("Generate a password"));
    let copy_password = suffix_button("edit-copy-symbolic", crate::i18n::tr("Copy password"));
    {
        let password = password.clone();
        copy_password
            .connect_clicked(move |_| crate::gui::clipboard::copy_text(&password.text(), 30));
    }
    password.add_suffix(&generate);
    password.add_suffix(&copy_password);
    hide_edit_icon(&password);
    credentials.add(&password);
    groups.push(credentials);

    // Per-entry password rules, right below the password row.
    groups.push(password_rules_group(&password, &generate, state));

    // Notes ------------------------------------------------------------
    let notes_group = adw::PreferencesGroup::new();
    notes_group.set_title(crate::i18n::tr("Notes"));
    let notes = gtk4::TextView::new();
    notes.set_wrap_mode(gtk4::WrapMode::WordChar);
    notes.set_top_margin(12);
    notes.set_bottom_margin(12);
    notes.set_left_margin(12);
    notes.set_right_margin(12);
    notes.add_css_class("entry-editor-notes-text");
    notes.buffer().set_text(&state.borrow().notes);
    {
        let state = state.clone();
        let buffer = notes.buffer();
        buffer.connect_changed(move |buffer| {
            state.borrow_mut().notes =
                buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
        });
    }
    let notes_view = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(150)
        .child(&notes)
        .build();
    notes_view.add_css_class("entry-editor-notes");
    notes_view.add_css_class("card");
    notes_group.add(&notes_view);
    groups.push(notes_group);

    // Tags -------------------------------------------------------------
    let tags_group = adw::PreferencesGroup::new();
    let tags = adw::EntryRow::new();
    tags.set_title(crate::i18n::tr("Tags"));
    tags.set_text(&state.borrow().tags.join(", "));
    {
        let state = state.clone();
        tags.connect_changed(move |row| {
            state.borrow_mut().tags = row
                .text()
                .split([',', ';'])
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect();
        });
    }
    hide_edit_icon(&tags);
    tags_group.add(&tags);
    groups.push(tags_group);

    // Expiry -----------------------------------------------------------
    let expiry_group = adw::PreferencesGroup::new();
    expiry_group.set_title(crate::i18n::tr("Expiration"));
    let expires = evaluate_expiry_check(state);
    expires.set_valign(gtk4::Align::Center);
    let expiry = gtk4::Entry::new();
    expiry.set_text(&format_datetime(&state.borrow().expiry));
    expiry.set_width_chars(18);
    expiry.set_valign(gtk4::Align::Center);
    expiry.set_sensitive(state.borrow().expires);
    {
        let state = state.clone();
        expiry.connect_changed(move |e| state.borrow_mut().expiry = e.text().to_string());
    }
    {
        let expiry = expiry.clone();
        let state = state.clone();
        expires.connect_toggled(move |check| {
            let active = check.is_active();
            expiry.set_sensitive(active);
            state.borrow_mut().expires = active;
        });
    }

    let presets = gtk4::MenuButton::new();
    presets.set_icon_name("view-list-symbolic");
    presets.set_tooltip_text(Some(crate::i18n::tr("Predefined dates")));
    presets.add_css_class("flat");
    presets.add_css_class("entry-editor-field-button");
    presets.set_valign(gtk4::Align::Center);
    let popover = gtk4::Popover::new();
    let preset_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    preset_box.set_margin_top(6);
    preset_box.set_margin_bottom(6);
    preset_box.set_margin_start(6);
    preset_box.set_margin_end(6);
    let preset_items: &[(&str, i32, i32, i32)] = &[
        (crate::i18n::tr("Never"), 0, 0, 0),
        (crate::i18n::tr("1 day"), 1, 0, 0),
        (crate::i18n::tr("1 week"), 7, 0, 0),
        (crate::i18n::tr("2 weeks"), 14, 0, 0),
        (crate::i18n::tr("1 month"), 0, 1, 0),
        (crate::i18n::tr("3 months"), 0, 3, 0),
        (crate::i18n::tr("6 months"), 0, 6, 0),
        (crate::i18n::tr("1 year"), 0, 0, 1),
    ];
    for (label, days, months, years) in preset_items {
        let button = gtk4::Button::with_label(label);
        button.add_css_class("flat");
        button.set_halign(gtk4::Align::Fill);
        {
            let expires = expires.clone();
            let expiry = expiry.clone();
            let popover = popover.clone();
            let days = *days;
            let months = *months;
            let years = *years;
            button.connect_clicked(move |_| {
                popover.popdown();
                if days == 0 && months == 0 && years == 0 {
                    expires.set_active(false);
                    expiry.set_text("");
                } else {
                    if let Some(value) = preset_date(days, months, years) {
                        expires.set_active(true);
                        expiry.set_text(&format_datetime(&value));
                    }
                }
            });
        }
        preset_box.append(&button);
    }
    popover.set_child(Some(&preset_box));
    presets.set_popover(Some(&popover));

    let expiry_row = adw::ActionRow::new();
    expiry_row.set_title(crate::i18n::tr("Expires in"));
    expiry_row.add_prefix(&expires);
    expiry_row.add_suffix(&expiry);
    expiry_row.add_suffix(&presets);
    expiry_group.add(&expiry_row);
    groups.push(expiry_group);

    groups
}

/// Builds the "Follow rules required by the site/application" panel shown below
/// the password row. It mirrors the password tab of the generator and keeps the
/// selection in [`db::EntryEdit::password_rules`].
///
/// The password field itself is wired here because the two behaviors depend on
/// each other: typed characters activate the matching rule buttons, and the
/// "Do not allow rule changes when typing" option rejects characters outside
/// the selected rules.
fn password_rules_group(
    password: &adw::PasswordEntryRow,
    generate: &gtk4::Button,
    state: &Rc<EditorState>,
) -> adw::PreferencesGroup {
    crate::gui::generator::install_css();
    let initial = state.borrow().password_rules.clone();

    let group = adw::PreferencesGroup::new();
    group.set_title(crate::i18n::tr("Password rules"));

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(8);
    root.set_margin_bottom(8);
    root.set_margin_start(8);
    root.set_margin_end(8);

    let follow = gtk4::CheckButton::with_label(crate::i18n::tr("Follow rules required by the site/application"));
    follow.set_active(initial.enabled);
    follow.set_tooltip_text(Some(
        crate::i18n::tr("Use these rules when generating the password and validating typing"),
    ));
    root.append(&follow);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let block = gtk4::CheckButton::with_label(crate::i18n::tr("Do not allow rule changes when typing"));
    block.set_active(initial.block_changes);
    block.set_tooltip_text(Some(
        crate::i18n::tr("Refuses characters outside selected rules and does not automatically activate rules when typing"),
    ));
    content.append(&block);

    // Length, exactly like the generator window.
    let length_guard = Rc::new(Cell::new(false));
    let initial_length = initial.effective_length().clamp(1, 128) as f64;
    let size_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 128.0, 1.0);
    size_scale.set_hexpand(true);
    size_scale.set_draw_value(false);
    size_scale.set_value(initial_length);
    let size_spin = gtk4::SpinButton::with_range(1.0, 128.0, 1.0);
    size_spin.set_numeric(true);
    size_spin.set_value(initial_length);
    size_spin.set_width_chars(4);
    let size_label = gtk4::Label::new(Some(crate::i18n::tr("Size:")));
    size_label.set_xalign(1.0);
    size_label.set_valign(gtk4::Align::Center);
    let size_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    size_row.append(&size_label);
    size_row.append(&size_scale);
    size_row.append(&size_spin);
    content.append(&size_row);

    let type_label = gtk4::Label::new(Some(crate::i18n::tr("Character Type")));
    type_label.set_xalign(0.0);
    type_label.set_margin_top(6);
    content.append(&type_label);

    let char_grid = gtk4::FlowBox::new();
    char_grid.set_selection_mode(gtk4::SelectionMode::None);
    char_grid.set_homogeneous(true);
    char_grid.set_max_children_per_line(5);
    char_grid.set_min_children_per_line(1);
    char_grid.set_column_spacing(6);
    char_grid.set_row_spacing(6);
    char_grid.set_valign(gtk4::Align::Start);
    let mut rule_buttons: Vec<gtk4::ToggleButton> = Vec::new();
    for (index, (label, _)) in password_rules::GROUPS.iter().enumerate() {
        let button = gtk4::ToggleButton::new();
        let text = gtk4::Label::new(Some(crate::i18n::tr(label)));
        text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        text.set_max_width_chars(10);
        button.set_child(Some(&text));
        button.set_hexpand(true);
        button.add_css_class("gen-char");
        button.set_active(initial.groups.get(index).copied().unwrap_or(false));
        char_grid.append(&button);
        rule_buttons.push(button);
    }
    content.append(&char_grid);

    let extra = gtk4::Entry::new();
    extra.set_hexpand(true);
    extra.set_text(&initial.extra);
    let exclude = gtk4::Entry::new();
    exclude.set_hexpand(true);
    exclude.set_text(&initial.exclude);
    let hex = gtk4::ToggleButton::with_label(crate::i18n::tr("Hex"));
    hex.set_active(initial.hex);

    let extra_label = gtk4::Label::new(Some(crate::i18n::tr("Also choose from:")));
    extra_label.set_xalign(1.0);
    extra_label.set_valign(gtk4::Align::Center);
    let extra_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    extra_row.append(&extra_label);
    extra_row.append(&extra);

    let exclude_label = gtk4::Label::new(Some(crate::i18n::tr("Do not include:")));
    exclude_label.set_xalign(1.0);
    exclude_label.set_valign(gtk4::Align::Center);
    let exclude_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    exclude_row.append(&exclude_label);
    exclude_row.append(&exclude);
    exclude_row.append(&hex);

    content.append(&extra_row);
    content.append(&exclude_row);

    let similar = gtk4::CheckButton::with_label(crate::i18n::tr("Exclude similar characters"));
    similar.set_active(initial.similar);
    let all_groups = gtk4::CheckButton::with_label(crate::i18n::tr("All groups"));
    all_groups.set_tooltip_text(Some(
        crate::i18n::tr("Generate at least one character from each selected group"),
    ));
    all_groups.set_active(initial.all_groups);
    content.append(&similar);
    content.append(&all_groups);

    let revealer = gtk4::Revealer::new();
    revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
    revealer.set_reveal_child(initial.enabled);
    revealer.set_child(Some(&content));
    root.append(&revealer);
    group.add(&root);

    // Rule selection ----------------------------------------------------
    let syncing_rules = Rc::new(Cell::new(false));

    {
        let state = state.clone();
        let revealer = revealer.clone();
        follow.connect_toggled(move |check| {
            let active = check.is_active();
            state.borrow_mut().password_rules.enabled = active;
            revealer.set_reveal_child(active);
        });
    }
    {
        let state = state.clone();
        block.connect_toggled(move |check| {
            state.borrow_mut().password_rules.block_changes = check.is_active();
        });
    }
    for (index, button) in rule_buttons.iter().enumerate() {
        let state = state.clone();
        let password = password.clone();
        let syncing_rules = syncing_rules.clone();
        button.connect_toggled(move |button| {
            if syncing_rules.get() {
                return;
            }
            let active = button.is_active();
            // Enabling a rule while the field already holds a password could
            // silently change a saved password; only allow it when empty. When
            // the user types, the rules are activated automatically.
            if active && !password.text().is_empty() {
                syncing_rules.set(true);
                button.set_active(false);
                syncing_rules.set(false);
                button.error_bell();
                return;
            }
            state.borrow_mut().password_rules.groups[index] = active;
        });
    }
    {
        let state = state.clone();
        let guard = length_guard.clone();
        let spin = size_spin.clone();
        size_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            guard.set(true);
            spin.set_value(scale.value().round());
            guard.set(false);
            state.borrow_mut().password_rules.length = scale.value().round() as u32;
        });
    }
    {
        let state = state.clone();
        let guard = length_guard.clone();
        let scale = size_scale.clone();
        size_spin.connect_value_changed(move |spin| {
            if guard.get() {
                return;
            }
            guard.set(true);
            scale.set_value(spin.value());
            guard.set(false);
            state.borrow_mut().password_rules.length = spin.value_as_int() as u32;
        });
    }
    {
        let state = state.clone();
        extra.connect_changed(move |entry| {
            state.borrow_mut().password_rules.extra = entry.text().to_string();
        });
    }
    {
        let state = state.clone();
        exclude.connect_changed(move |entry| {
            state.borrow_mut().password_rules.exclude = entry.text().to_string();
        });
    }
    {
        let state = state.clone();
        hex.connect_toggled(move |button| {
            state.borrow_mut().password_rules.hex = button.is_active();
        });
    }
    {
        let state = state.clone();
        similar.connect_toggled(move |button| {
            state.borrow_mut().password_rules.similar = button.is_active();
        });
    }
    {
        let state = state.clone();
        all_groups.connect_toggled(move |button| {
            state.borrow_mut().password_rules.all_groups = button.is_active();
        });
    }

    // Generate + typing -------------------------------------------------
    let syncing_password = Rc::new(Cell::new(false));
    let last_password = Rc::new(RefCell::new(password.text().to_string()));

    {
        let state = state.clone();
        let password = password.clone();
        let syncing_password = syncing_password.clone();
        let last_password = last_password.clone();
        generate.connect_clicked(move |button| {
            let enabled = state.borrow().password_rules.enabled;
            let rules = if enabled {
                state.borrow().password_rules.clone()
            } else {
                // Without per-entry rules, follow the generator's global
                // configuration (password length and default character set).
                PasswordRules::global()
            };
            let generated = rules.generate();
            if generated.is_empty() {
                button.error_bell();
                return;
            }
            syncing_password.set(true);
            password.set_text(&generated);
            syncing_password.set(false);
            last_password.replace(generated.clone());
            state.borrow_mut().password = generated;
        });
    }
    {
        let state = state.clone();
        let syncing_password = syncing_password.clone();
        let last_password = last_password.clone();
        let syncing_rules = syncing_rules.clone();
        let rule_buttons = rule_buttons.clone();
        password.connect_changed(move |row| {
            let new = row.text().to_string();
            let old = last_password.borrow().clone();
            if new == old {
                return;
            }
            if syncing_password.get() {
                last_password.replace(new);
                return;
            }
            if !state.borrow().password_rules.enabled {
                state.borrow_mut().password = new.clone();
                last_password.replace(new);
                return;
            }

            let inserted = inserted_text(&old, &new);
            let block = state.borrow().password_rules.block_changes;
            if block {
                let rules = state.borrow().password_rules.clone();
                if !inserted.chars().all(|character| rules.allows(character)) {
                    // Put the field back where it was; the change is rejected
                    // as a whole, so a pasted block cannot be silently damaged.
                    syncing_password.set(true);
                    row.set_text(&old);
                    syncing_password.set(false);
                    row.error_bell();
                    return;
                }
            }

            state.borrow_mut().password = new.clone();
            if !block && !inserted.is_empty() {
                for (index, button) in rule_buttons.iter().enumerate() {
                    if button.is_active() {
                        continue;
                    }
                    if inserted
                        .chars()
                        .any(|character| password_rules::group_contains(index, character))
                    {
                        syncing_rules.set(true);
                        button.set_active(true);
                        syncing_rules.set(false);
                        state.borrow_mut().password_rules.groups[index] = true;
                    }
                }
            }
            last_password.replace(new);
        });
    }

    group
}

/// Text inserted between two versions of the password field. Used to inspect
/// only what the user typed or pasted, so deleting characters never triggers
/// rule validation.
fn inserted_text(old: &str, new: &str) -> String {
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let mut prefix = 0;
    while prefix < old_chars.len()
        && prefix < new_chars.len()
        && old_chars[prefix] == new_chars[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_chars.len().saturating_sub(prefix)
        && suffix < new_chars.len().saturating_sub(prefix)
        && old_chars[old_chars.len() - 1 - suffix] == new_chars[new_chars.len() - 1 - suffix]
    {
        suffix += 1;
    }
    new_chars[prefix..new_chars.len() - suffix]
        .iter()
        .collect()
}

fn evaluate_expiry_check(state: &Rc<EditorState>) -> gtk4::CheckButton {
    let check = gtk4::CheckButton::new();
    check.set_active(state.borrow().expires);
    check
}

// ---------------------------------------------------------------------------
// Page: Advanced
// ---------------------------------------------------------------------------

fn page_advanced(
    window: &gtk4::Window,
    state: &Rc<EditorState>,
) -> Vec<adw::PreferencesGroup> {
    // Extra attributes --------------------------------------------------
    let attributes_group = adw::PreferencesGroup::new();
    attributes_group.set_title(crate::i18n::tr("Extra Attributes"));

    let fields_list = gtk4::ListBox::new();
    fields_list.set_selection_mode(gtk4::SelectionMode::Single);
    fields_list.add_css_class("entry-editor-list");
    let fields_scroll = scrolled(&fields_list, 200);
    fields_scroll.add_css_class("card");
    fields_scroll.set_vexpand(false);
    let field_rows: Rc<RefCell<Vec<(gtk4::Entry, gtk4::Entry)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let field_selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let syncing: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let protect = check_box(crate::i18n::tr("Protect"));
    protect.set_halign(gtk4::Align::Start);
    let reveal = gtk4::ToggleButton::with_label(crate::i18n::tr("Reveal"));
    reveal.set_halign(gtk4::Align::Fill);

    let add_field = action_button(crate::i18n::tr("Add"));
    let remove_field = action_button(crate::i18n::tr("Remove"));
    let rename_field = action_button(crate::i18n::tr("Edit Name"));
    let field_buttons = button_row();
    field_buttons.append(&add_field);
    field_buttons.append(&remove_field);
    field_buttons.append(&rename_field);
    field_buttons.append(&protect);
    field_buttons.append(&reveal);
    field_buttons.set_margin_top(6);

    attributes_group.add(&fields_scroll);
    attributes_group.add(&field_buttons);

    // Selection / protect / reveal --------------------------------------
    {
        let state = state.clone();
        let rows = field_rows.clone();
        let selected = field_selected.clone();
        let syncing = syncing.clone();
        let protect = protect.clone();
        let reveal = reveal.clone();
        fields_list.connect_row_selected(move |_, row| {
            let index = row.map(|row| row.index() as usize);
            selected.set(index);
            syncing.set(true);
            if let Some(index) = index {
                let protected = state
                    .borrow()
                    .custom_fields
                    .get(index)
                    .map(|field| field.protected)
                    .unwrap_or(false);
                protect.set_active(protected);
                if let Some((_, value)) = rows.borrow().get(index) {
                    value.set_visibility(!protected || reveal.is_active());
                }
            } else {
                protect.set_active(false);
            }
            syncing.set(false);
        });
    }
    {
        let state = state.clone();
        let rows = field_rows.clone();
        let selected = field_selected.clone();
        let syncing = syncing.clone();
        let reveal = reveal.clone();
        protect.connect_toggled(move |check| {
            if syncing.get() {
                return;
            }
            let Some(index) = selected.get() else { return };
            let active = check.is_active();
            if let Some(field) = state.borrow_mut().custom_fields.get_mut(index) {
                field.protected = active;
            }
            if let Some((_, value)) = rows.borrow().get(index) {
                value.set_visibility(!active || reveal.is_active());
            }
        });
    }
    {
        let state = state.clone();
        let rows = field_rows.clone();
        let selected = field_selected.clone();
        reveal.connect_toggled(move |toggle| {
            let Some(index) = selected.get() else { return };
            let protected = state
                .borrow()
                .custom_fields
                .get(index)
                .map(|field| field.protected)
                .unwrap_or(false);
            if let Some((_, value)) = rows.borrow().get(index) {
                value.set_visibility(!protected || toggle.is_active());
            }
        });
    }
    {
        let state = state.clone();
        let list = fields_list.clone();
        let rows = field_rows.clone();
        add_field.connect_clicked(move |_| {
            let index = {
                let mut edit = state.borrow_mut();
                edit.custom_fields.push(db::CustomField::default());
                edit.custom_fields.len() - 1
            };
            rebuild_fields(&list, &rows, &state, Some(index));
            if let Some((name, _)) = rows.borrow().get(index) {
                name.grab_focus();
            }
        });
    }
    {
        let state = state.clone();
        let list = fields_list.clone();
        let rows = field_rows.clone();
        let selected = field_selected.clone();
        remove_field.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            {
                let mut edit = state.borrow_mut();
                if index < edit.custom_fields.len() {
                    edit.custom_fields.remove(index);
                }
            }
            selected.set(None);
            rebuild_fields(&list, &rows, &state, None);
        });
    }
    {
        let rows = field_rows.clone();
        let selected = field_selected.clone();
        rename_field.connect_clicked(move |_| {
            if let Some(index) = selected.get() {
                if let Some((name, _)) = rows.borrow().get(index) {
                    name.grab_focus();
                }
            }
        });
    }

    rebuild_fields(&fields_list, &field_rows, state, None);

    // Attachments -------------------------------------------------------
    let attachments_group = adw::PreferencesGroup::new();
    attachments_group.set_title(crate::i18n::tr("Attachments"));

    let attachment_rows: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let attachment_selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    let attachment_list = gtk4::ListBox::new();
    attachment_list.set_selection_mode(gtk4::SelectionMode::Single);
    attachment_list.add_css_class("entry-editor-list");

    let attachment_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    attachment_header.add_css_class("entry-editor-list-header");
    let name_header = gtk4::Label::new(Some(crate::i18n::tr("Name")));
    name_header.set_hexpand(true);
    name_header.set_xalign(0.0);
    let size_header = gtk4::Label::new(Some(crate::i18n::tr("Size")));
    size_header.set_width_chars(12);
    size_header.set_xalign(0.5);
    attachment_header.append(&name_header);
    attachment_header.append(&size_header);

    let attachment_view = scrolled(&attachment_list, 260);
    let attachment_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    attachment_box.add_css_class("card");
    attachment_box.append(&attachment_header);
    attachment_box.append(&attachment_view);

    let new_attachment = action_button(crate::i18n::tr("New"));
    let add_attachment = action_button(crate::i18n::tr("Add"));
    let view_attachment = action_button(crate::i18n::tr("Preview"));
    let open_attachment = action_button(crate::i18n::tr("Open"));
    let save_attachment = action_button(crate::i18n::tr("Save"));
    let remove_attachment = action_button(crate::i18n::tr("Remove"));
    let attachment_buttons = button_row();
    attachment_buttons.append(&new_attachment);
    attachment_buttons.append(&add_attachment);
    attachment_buttons.append(&view_attachment);
    attachment_buttons.append(&open_attachment);
    attachment_buttons.append(&save_attachment);
    attachment_buttons.append(&remove_attachment);
    attachment_buttons.set_margin_top(6);

    attachments_group.add(&attachment_box);
    attachments_group.add(&attachment_buttons);

    {
        let selected = attachment_selected.clone();
        let rows = attachment_rows.clone();
        attachment_list.connect_row_selected(move |_, row| {
            selected.set(row.and_then(|row| rows.borrow().get(row.index() as usize).copied()));
        });
    }
    {
        let window = window.clone();
        let state = state.clone();
        let list = attachment_list.clone();
        let rows = attachment_rows.clone();
        new_attachment.connect_clicked(move |_| {
            let state = state.clone();
            let list = list.clone();
            let rows = rows.clone();
            prompt_text(&window, crate::i18n::tr("New attachment"), "", move |name| {
                if name.trim().is_empty() {
                    return;
                }
                state.borrow_mut().attachments.push(db::AttachmentDraft {
                    name: name.trim().to_string(),
                    size: 0,
                    data: Some(Vec::new()),
                    removed: false,
                });
                rebuild_attachments(&list, &rows, &state, None);
            });
        });
    }
    {
        let state = state.clone();
        let list = attachment_list.clone();
        let rows = attachment_rows.clone();
        let window = window.clone();
        add_attachment.connect_clicked(move |_| {
            let state = state.clone();
            let list = list.clone();
            let rows = rows.clone();
            choose_file(&window, crate::i18n::tr("Add attachment"), false, move |path| {
                let Ok(bytes) = std::fs::read(&path) else { return };
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| crate::i18n::tr("attachment").to_string());
                state.borrow_mut().attachments.push(db::AttachmentDraft {
                    size: bytes.len(),
                    name,
                    data: Some(bytes),
                    removed: false,
                });
                rebuild_attachments(&list, &rows, &state, None);
            });
        });
    }
    {
        let state = state.clone();
        let selected = attachment_selected.clone();
        let window = window.clone();
        view_attachment.connect_clicked(move |_| {
            if let Some(index) = selected.get() {
                if let Some(data) = attachment_bytes(&state, index) {
                    let name = state
                        .borrow()
                        .attachments
                        .get(index)
                        .map(|item| item.name.clone())
                        .unwrap_or_else(|| crate::i18n::tr("attachment").to_string());
                    open_attachment_data(&window, &name, &data);
                }
            }
        });
    }
    {
        let state = state.clone();
        let selected = attachment_selected.clone();
        let window = window.clone();
        open_attachment.connect_clicked(move |_| {
            if let Some(index) = selected.get() {
                if let Some(data) = attachment_bytes(&state, index) {
                    let name = state
                        .borrow()
                        .attachments
                        .get(index)
                        .map(|item| item.name.clone())
                        .unwrap_or_else(|| crate::i18n::tr("attachment").to_string());
                    open_attachment_data(&window, &name, &data);
                }
            }
        });
    }
    {
        let state = state.clone();
        let selected = attachment_selected.clone();
        let window = window.clone();
        save_attachment.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            let Some(data) = attachment_bytes(&state, index) else { return };
            let name = state
                .borrow()
                .attachments
                .get(index)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| crate::i18n::tr("attachment").to_string());
            save_attachment_data(&window, &name, &data);
        });
    }
    {
        let state = state.clone();
        let list = attachment_list.clone();
        let rows = attachment_rows.clone();
        let selected = attachment_selected.clone();
        remove_attachment.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            if let Some(item) = state.borrow_mut().attachments.get_mut(index) {
                item.removed = true;
            }
            selected.set(None);
            rebuild_attachments(&list, &rows, &state, None);
        });
    }

    rebuild_attachments(&attachment_list, &attachment_rows, state, None);

    // Reports / colors --------------------------------------------------
    let reports_group = adw::PreferencesGroup::new();
    reports_group.set_title(crate::i18n::tr("Reports and colors"));

    let exclude = check_box(crate::i18n::tr("Exclude from database reports"));
    exclude.set_active(state.borrow().exclude_from_reports);
    {
        let state = state.clone();
        exclude.connect_toggled(move |check| {
            state.borrow_mut().exclude_from_reports = check.is_active();
        });
    }
    reports_group.add(&exclude);

    let colors_box = button_row();
    colors_box.set_child_spacing(18);
    let foreground_enabled = check_box(crate::i18n::tr("Foreground color:"));
    let initial_fg = state.borrow().foreground_color.clone();
    foreground_enabled.set_active(initial_fg.is_some());
    let (foreground, foreground_rgba) = {
        let state = state.clone();
        color_circle(
            window,
            initial_fg
                .as_deref()
                .map(rgba_from_hex)
                .unwrap_or_else(|| gtk4::gdk::RGBA::new(1.0, 1.0, 1.0, 1.0)),
            move |rgba| {
                if state.borrow().foreground_color.is_some() {
                    state.borrow_mut().foreground_color = Some(rgba_hex(&rgba));
                }
            },
        )
    };
    foreground.set_valign(gtk4::Align::Center);
    foreground.set_sensitive(initial_fg.is_some());
    {
        let state = state.clone();
        let color = foreground.clone();
        let rgba = foreground_rgba.clone();
        foreground_enabled.connect_toggled(move |check| {
            let active = check.is_active();
            color.set_sensitive(active);
            state.borrow_mut().foreground_color = if active {
                Some(rgba_hex(&rgba.borrow()))
            } else {
                None
            };
        });
    }
    let foreground_pair = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    foreground_pair.append(&foreground_enabled);
    foreground_pair.append(&foreground);
    colors_box.append(&foreground_pair);

    let background_enabled = check_box(crate::i18n::tr("Background color:"));
    let initial_bg = state.borrow().background_color.clone();
    background_enabled.set_active(initial_bg.is_some());
    let (background, background_rgba) = {
        let state = state.clone();
        color_circle(
            window,
            initial_bg
                .as_deref()
                .map(rgba_from_hex)
                .unwrap_or_else(|| gtk4::gdk::RGBA::new(1.0, 1.0, 1.0, 1.0)),
            move |rgba| {
                if state.borrow().background_color.is_some() {
                    state.borrow_mut().background_color = Some(rgba_hex(&rgba));
                }
            },
        )
    };
    background.set_valign(gtk4::Align::Center);
    background.set_sensitive(initial_bg.is_some());
    {
        let state = state.clone();
        let color = background.clone();
        let rgba = background_rgba.clone();
        background_enabled.connect_toggled(move |check| {
            let active = check.is_active();
            color.set_sensitive(active);
            state.borrow_mut().background_color = if active {
                Some(rgba_hex(&rgba.borrow()))
            } else {
                None
            };
        });
    }
    let background_pair = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    background_pair.append(&background_enabled);
    background_pair.append(&background);
    colors_box.append(&background_pair);
    reports_group.add(&colors_box);

    vec![attributes_group, attachments_group, reports_group]
}

fn rebuild_fields(
    list: &gtk4::ListBox,
    rows: &Rc<RefCell<Vec<(gtk4::Entry, gtk4::Entry)>>>,
    state: &Rc<EditorState>,
    select: Option<usize>,
) {
    list.remove_all();
    rows.borrow_mut().clear();
    let fields = state.borrow().custom_fields.clone();
    for (index, field) in fields.iter().enumerate() {
        let name = flat_entry(&field.name);
        let value = flat_entry(&field.value);
        value.set_visibility(!field.protected);
        value.set_input_purpose(gtk4::InputPurpose::Password);

        {
            let state = state.clone();
            name.connect_changed(move |entry| {
                if let Some(field) = state.borrow_mut().custom_fields.get_mut(index) {
                    field.name = entry.text().to_string();
                }
            });
        }
        {
            let state = state.clone();
            value.connect_changed(move |entry| {
                if let Some(field) = state.borrow_mut().custom_fields.get_mut(index) {
                    field.value = entry.text().to_string();
                }
            });
        }

        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        cell.append(&name);
        cell.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        cell.append(&value);
        row.set_child(Some(&cell));
        list.append(&row);
        rows.borrow_mut().push((name, value));
    }
    if let Some(index) = select {
        if let Some(row) = list.row_at_index(index as i32) {
            list.select_row(Some(&row));
        }
    }
}

fn rebuild_attachments(
    list: &gtk4::ListBox,
    rows: &Rc<RefCell<Vec<usize>>>,
    state: &Rc<EditorState>,
    select: Option<usize>,
) {
    list.remove_all();
    rows.borrow_mut().clear();
    let attachments = state.borrow().attachments.clone();
    for (index, attachment) in attachments.iter().enumerate() {
        if attachment.removed {
            continue;
        }
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        let name = gtk4::Label::new(Some(&attachment.name));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        let size = gtk4::Label::new(Some(&human_size(attachment.size)));
        size.set_width_chars(12);
        size.set_xalign(0.5);
        size.add_css_class("dim-label");
        cell.append(&name);
        cell.append(&size);
        row.set_child(Some(&cell));
        list.append(&row);
        rows.borrow_mut().push(index);
    }
    if let Some(index) = select {
        if let Some(row) = list.row_at_index(index as i32) {
            list.select_row(Some(&row));
        }
    }
}

// ---------------------------------------------------------------------------
// Page: Icon
// ---------------------------------------------------------------------------

fn page_icon(
    window: &gtk4::Window,
    state: &Rc<EditorState>,
    refresh_slot: &Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    custom_radio_slot: &Rc<RefCell<Option<gtk4::CheckButton>>>,
) -> gtk4::Box {
    let page = page_box();

    let use_standard = check_box(crate::i18n::tr("Symbolic"));
    use_standard.set_active(state.borrow().custom_icon_index.is_none());

    // Every icon from the cached Simple Icons set, shown in a lazy grid: the
    // list has a few thousand entries, so GtkGridView only builds the cells
    // that are actually visible.
    let icon_names: Rc<Vec<String>> = Rc::new(crate::core::simple_icons::icon_names());
    // Shared query: the same text filters the symbolic grid and the favicon
    // grid below it, so the user only has one field to type in.
    let icon_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let string_list = gtk4::StringList::new(
        &icon_names.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let icon_filter = gtk4::CustomFilter::new({
        let query = icon_query.clone();
        move |object| {
            let query = query.borrow();
            if query.is_empty() {
                return true;
            }
            object
                .downcast_ref::<gtk4::StringObject>()
                .map(|item| item.string().to_lowercase().contains(query.as_str()))
                .unwrap_or(false)
        }
    });
    let filtered_icons = gtk4::FilterListModel::new(
        Some(string_list.clone()),
        Some(icon_filter.clone()),
    );
    let icon_selection = gtk4::SingleSelection::new(Some(filtered_icons));
    icon_selection.set_autoselect(false);
    icon_selection.set_can_unselect(true);
    let icon_grid =
        gtk4::GridView::new(Some(icon_selection.clone()), None::<gtk4::ListItemFactory>);
    // min-columns only caps how narrow the grid may get: the view still fits
    // as many columns as the available width allows (up to max-columns), so a
    // single minimum column lets the editor shrink to the window's 360px floor
    // instead of forcing the whole page wider.
    icon_grid.set_min_columns(1);
    icon_grid.set_max_columns(12);
    icon_grid.add_css_class("entry-editor-icon-grid");

    let factory = gtk4::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk4::ListItem>() else { return };
        let image = gtk4::Image::new();
        image.set_pixel_size(crate::icons::FAVICON_SIZE);
        item.set_child(Some(&image));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk4::ListItem>() else { return };
        let Some(image) = item.child().and_then(|child| child.downcast::<gtk4::Image>().ok()) else {
            return;
        };
        if let Some(name) = item
            .item()
            .and_then(|object| object.downcast::<gtk4::StringObject>().ok())
        {
            image.set_icon_name(Some(name.string().as_str()));
        }
    });
    icon_grid.set_factory(Some(&factory));
    // A single click both selects the icon and commits it to the editor.
    // Committing from `activate` instead of `selected-notify` keeps the search
    // filter from changing the entry's icon when it reorders the rows.
    icon_grid.set_single_click_activate(true);

    let selected_icon: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new({
        let edit = state.borrow();
        edit.icon_name
            .clone()
            .or_else(|| Some(crate::icons::entry_icon(edit.icon_id).to_string()))
    }));
    if let Some(selected) = selected_icon.borrow().as_ref() {
        if let Some(index) = icon_names.iter().position(|name| name == selected) {
            icon_selection.set_selected(index as u32);
        }
    }

    {
        let state = state.clone();
        let use_standard = use_standard.clone();
        let selected_icon = selected_icon.clone();
        let icon_selection = icon_selection.clone();
        icon_grid.connect_activate(move |_, position| {
            let Some(name) = icon_selection
                .item(position)
                .and_then(|object| object.downcast::<gtk4::StringObject>().ok())
                .map(|item| item.string().to_string())
            else {
                return;
            };
            *selected_icon.borrow_mut() = Some(name.clone());
            let mut edit = state.borrow_mut();
            edit.icon_name = Some(name);
            edit.icon_id = None;
            edit.custom_icon_index = None;
            edit.custom_icon_new = None;
            drop(edit);
            icon_selection.set_selected(position);
            use_standard.set_active(true);
        });
    }

    let standard_view = scrolled(&icon_grid, 220);
    standard_view.add_css_class("card");

    let use_custom = check_box(crate::i18n::tr("Favicon"));
    use_custom.set_group(Some(&use_standard));
    let custom_selected = Rc::new(Cell::new(state.borrow().custom_icon_index));
    use_custom.set_active(state.borrow().custom_icon_index.is_some());
    *custom_radio_slot.borrow_mut() = Some(use_custom.clone());

    let custom_flow = adw::WrapBox::new();
    custom_flow.set_child_spacing(2);
    custom_flow.set_line_spacing(2);
    custom_flow.set_natural_line_length(360);
    custom_flow.set_margin_top(6);
    custom_flow.set_margin_bottom(6);
    custom_flow.set_margin_start(6);
    custom_flow.set_margin_end(6);
    custom_flow.add_css_class("entry-editor-icon-flow");
    let custom_view = scrolled(&custom_flow, 220);
    custom_view.add_css_class("card");

    {
        let state = state.clone();
        let custom_selected = custom_selected.clone();
        let selected_icon = selected_icon.clone();
        use_standard.connect_toggled(move |check| {
            if check.is_active() {
                let mut edit = state.borrow_mut();
                if edit.icon_name.is_none() {
                    edit.icon_name = selected_icon.borrow().clone();
                }
                edit.custom_icon_index = None;
                edit.custom_icon_new = None;
                drop(edit);
                custom_selected.set(None);
            }
        });
    }
    {
        let state = state.clone();
        let custom_selected = custom_selected.clone();
        use_custom.connect_toggled(move |check| {
            if check.is_active() {
                let index = custom_selected.get();
                let mut edit = state.borrow_mut();
                edit.icon_id = None;
                edit.custom_icon_index = index;
            }
        });
    }

    let rebuild_custom: Rc<dyn Fn()> = {
        let state = state.clone();
        let flow = custom_flow.clone();
        let use_custom = use_custom.clone();
        let custom_selected = custom_selected.clone();
        let icon_query = icon_query.clone();
        Rc::new(move || {
            while let Some(child) = flow.first_child() {
                flow.remove(&child);
            }
            let query = icon_query.borrow().clone();
            let mut first: Option<gtk4::ToggleButton> = None;
            let mut buttons: Vec<(usize, gtk4::ToggleButton)> = Vec::new();
            for (index, data, label) in &db::custom_icon_labels() {
                if !query.is_empty() {
                    // Favicons have no slug of their own, so they are matched
                    // against the titles and URLs of the entries using them.
                    let searchable = format!(
                        "{} custom icon {} favicon",
                        label,
                        index + 1
                    )
                    .to_lowercase();
                    if !searchable.contains(&query) {
                        continue;
                    }
                }
                let button = gtk4::ToggleButton::new();
                button.add_css_class("entry-editor-icon-button");
                let tooltip = if label.is_empty() {
                    crate::i18n::tr_fmt("Custom icon {}", &[(index + 1).to_string()])
                } else {
                    crate::i18n::tr_fmt(
                        "Custom icon {} — {}",
                        &[(index + 1).to_string(), label.clone()],
                    )
                };
                button.set_tooltip_text(Some(&tooltip));
                button.set_child(Some(&icon_image(data)));
                match &first {
                    Some(first) => button.set_group(Some(first)),
                    None => first = Some(button.clone()),
                }
                {
                    let state = state.clone();
                    let use_custom = use_custom.clone();
                    let custom_selected = custom_selected.clone();
                    let index = *index;
                    button.connect_toggled(move |button| {
                        if button.is_active() {
                            // Rebuilding the filtered list re-activates the
                            // already chosen favicon; that is not a change.
                            if state.borrow().custom_icon_index == Some(index) {
                                return;
                            }
                            let mut edit = state.borrow_mut();
                            edit.icon_id = None;
                            edit.custom_icon_index = Some(index);
                            edit.custom_icon_new = None;
                            drop(edit);
                            custom_selected.set(Some(index));
                            use_custom.set_active(true);
                        }
                    });
                }
                flow.append(&button);
                buttons.push((*index, button));
            }
            let preview = state.borrow().custom_icon_new.clone();
            if let Some(data) = preview {
                let button = gtk4::ToggleButton::new();
                button.add_css_class("entry-editor-icon-button");
                button.set_tooltip_text(Some(crate::i18n::tr("Selected icon")));
                button.set_child(Some(&icon_image(&data)));
                if let Some(first) = &first {
                    button.set_group(Some(first));
                }
                let state = state.clone();
                let use_custom = use_custom.clone();
                let custom_selected = custom_selected.clone();
                button.connect_toggled(move |button| {
                    if button.is_active() {
                        if state.borrow().custom_icon_new.as_ref() == Some(&data) {
                            return;
                        }
                        let mut edit = state.borrow_mut();
                        edit.icon_id = None;
                        edit.custom_icon_index = None;
                        edit.custom_icon_new = Some(data.clone());
                        drop(edit);
                        custom_selected.set(None);
                        use_custom.set_active(true);
                    }
                });
                flow.append(&button);
                button.set_active(true);
            } else if let Some(index) = custom_selected.get() {
                if let Some((_, button)) =
                    buttons.iter().find(|(candidate, _)| *candidate == index)
                {
                    button.set_active(true);
                }
            }
        })
    };
    *refresh_slot.borrow_mut() = Some(rebuild_custom.clone());
    rebuild_custom();

    // One search field above both grids: the symbolic icons and the favicons
    // are filtered together as the user types.
    let icon_search = gtk4::SearchEntry::new();
    icon_search.set_placeholder_text(Some(crate::i18n::tr("Search icon or favicon")));
    icon_search.add_css_class("inline-search");
    icon_search.set_hexpand(true);
    let search_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    search_box.add_css_class("search-box");
    search_box.set_margin_top(6);
    search_box.set_margin_bottom(6);
    search_box.append(&icon_search);
    page.append(&search_box);
    {
        let icon_query = icon_query.clone();
        let icon_filter = icon_filter.clone();
        let icon_selection = icon_selection.clone();
        let selected_icon = selected_icon.clone();
        let rebuild_custom = rebuild_custom.clone();
        icon_search.connect_search_changed(move |entry| {
            *icon_query.borrow_mut() = entry.text().to_lowercase();
            icon_filter.changed(gtk4::FilterChange::Different);
            // Re-filtering may move the SingleSelection to another row. That
            // is not a user choice, so keep the icon stored in the entry and
            // only restore the highlight when the filter still shows it.
            let current = selected_icon.borrow().clone();
            let index = current
                .as_deref()
                .and_then(|name| {
                    (0..icon_selection.n_items()).find(|&position| {
                        icon_selection
                            .item(position)
                            .and_then(|object| object.downcast::<gtk4::StringObject>().ok())
                            .is_some_and(|item| item.string() == name)
                    })
                })
                .unwrap_or(gtk4::INVALID_LIST_POSITION);
            icon_selection.set_selected(index);
            rebuild_custom();
        });
    }

    // PreferencesGroup measures arbitrary children with their natural height,
    // so give the icon picker a stable minimum or the flow boxes collapse to a
    // few pixels and no icon is visible.
    let paned = gtk4::Paned::new(gtk4::Orientation::Vertical);
    paned.add_css_class("entry-editor-icon-paned");
    paned.set_vexpand(false);
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_start_child(false);
    paned.set_shrink_end_child(false);
    paned.set_position(190);

    let standard_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    standard_box.append(&use_standard);
    standard_box.append(&standard_view);
    let custom_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    custom_box.append(&use_custom);
    custom_box.append(&custom_view);
    paned.set_start_child(Some(&standard_box));
    paned.set_end_child(Some(&custom_box));
    page.append(&paned);

    let bottom = button_row();
    let choose = gtk4::Button::with_label(crate::i18n::tr("Choose icon..."));
    let url = gtk4::Entry::new();
    url.set_text(&state.borrow().url);
    url.set_hexpand(true);
    {
        let state = state.clone();
        url.connect_changed(move |entry| state.borrow_mut().url = entry.text().to_string());
    }
    let download = gtk4::Button::with_label(crate::i18n::tr("Download favicon"));
    bottom.append(&choose);
    bottom.append(&url);
    bottom.append(&download);
    page.append(&bottom);

    {
        let state = state.clone();
        let use_custom = use_custom.clone();
        let rebuild_custom = rebuild_custom.clone();
        let window = window.clone();
        choose.connect_clicked(move |_| {
            let state = state.clone();
            let use_custom = use_custom.clone();
            let rebuild_custom = rebuild_custom.clone();
            choose_file(&window, crate::i18n::tr("Choose icon"), false, move |path| {
                let Ok(data) = std::fs::read(&path) else { return };
                {
                    let mut edit = state.borrow_mut();
                    edit.custom_icon_new = Some(data);
                    edit.custom_icon_index = None;
                    edit.icon_id = None;
                }
                use_custom.set_active(true);
                rebuild_custom();
            });
        });
    }
    {
        let state = state.clone();
        let use_custom = use_custom.clone();
        let rebuild_custom = rebuild_custom.clone();
        let url = url.clone();
        download.connect_clicked(move |_| {
            let target = url.text().to_string();
            if let Some(data) = download_favicon(&target) {
                {
                    let mut edit = state.borrow_mut();
                    edit.custom_icon_new = Some(data);
                    edit.custom_icon_index = None;
                    edit.icon_id = None;
                }
                use_custom.set_active(true);
                rebuild_custom();
            }
        });
    }

    page
}

fn icon_image(data: &[u8]) -> gtk4::Widget {
    crate::icons::favicon_widget(data)
}

// ---------------------------------------------------------------------------
// Page: Auto-Type
// ---------------------------------------------------------------------------

fn page_autotype(state: &Rc<EditorState>) -> gtk4::Box {
    let page = page_box();

    let enabled = check_box(crate::i18n::tr("Enable Auto-Type for this entry"));
    enabled.set_active(state.borrow().autotype_enabled);
    {
        let state = state.clone();
        enabled.connect_toggled(move |check| {
            state.borrow_mut().autotype_enabled = check.is_active();
        });
    }
    page.append(&enabled);

    let inherit = check_box(
        crate::i18n::tr("Inherit the group's predefined Auto-Type sequence"),
    );
    inherit.set_active(state.borrow().autotype_inherit);
    let custom = check_box(crate::i18n::tr("Use a custom Auto-Type sequence:"));
    custom.set_group(Some(&inherit));

    let sequence = gtk4::Entry::new();
    sequence.set_hexpand(true);
    sequence.set_placeholder_text(Some(crate::i18n::tr("{USERNAME}{TAB}{PASSWORD}{ENTER}")));
    if !state.borrow().autotype_inherit {
        sequence.set_text(&state.borrow().autotype_sequence);
    }
    sequence.set_sensitive(!state.borrow().autotype_inherit);
    {
        let state = state.clone();
        sequence.connect_changed(move |entry| {
            state.borrow_mut().autotype_sequence = entry.text().to_string();
        });
    }
    {
        let sequence = sequence.clone();
        let state = state.clone();
        custom.connect_toggled(move |check| {
            if check.is_active() {
                sequence.set_sensitive(true);
                state.borrow_mut().autotype_inherit = false;
            } else {
                sequence.set_sensitive(false);
                state.borrow_mut().autotype_inherit = true;
            }
        });
    }
    {
        let state = state.clone();
        inherit.connect_toggled(move |check| {
            if check.is_active() {
                state.borrow_mut().autotype_inherit = true;
            }
        });
    }

    page.append(&inherit);
    let sequence_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    sequence_row.append(&custom);
    sequence_row.append(&sequence);
    let help = gtk4::Button::with_label(crate::i18n::tr("?"));
    help.set_tooltip_text(Some(
        crate::i18n::tr("Placeholders: {USERNAME} {PASSWORD} {TITLE} {URL} {TAB} {ENTER} {SPACE} {DELAY 100}"),
    ));
    sequence_row.append(&help);
    page.append(&responsive_row(sequence_row));

    // Window associations ------------------------------------------------
    page.append(&section(crate::i18n::tr("Window Associations")));

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.add_css_class("boxed-list");
    let view = scrolled(&list, 300);
    let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let syncing: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let assoc_window = gtk4::Entry::new();
    assoc_window.set_hexpand(true);
    let assoc_specific =
        check_box(crate::i18n::tr("Use a specific sequence for this association:"));
    let assoc_sequence = gtk4::Entry::new();
    assoc_sequence.set_hexpand(true);
    assoc_sequence.set_sensitive(false);

    let dropdown = gtk4::MenuButton::new();
    dropdown.set_icon_name("pan-down-symbolic");
    dropdown.set_tooltip_text(Some(crate::i18n::tr("Choose window title")));
    let popover = gtk4::Popover::new();
    let popover_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    popover_box.set_margin_top(6);
    popover_box.set_margin_bottom(6);
    popover_box.set_margin_start(6);
    popover_box.set_margin_end(6);
    let mut titles: Vec<String> = vec!["*".to_string()];
    for entry in db::all_entries() {
        if !entry.title.is_empty() && !titles.contains(&entry.title) {
            titles.push(entry.title);
        }
    }
    for title in titles {
        let button = gtk4::Button::with_label(&title);
        button.add_css_class("flat");
        button.set_halign(gtk4::Align::Fill);
        let assoc_window = assoc_window.clone();
        let popover = popover.clone();
        button.connect_clicked(move |_| {
            assoc_window.set_text(&title);
            popover.popdown();
        });
        popover_box.append(&button);
    }
    popover.set_child(Some(&popover_box));
    dropdown.set_popover(Some(&popover));

    let window_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    window_row.append(&assoc_window);
    window_row.append(&dropdown);

    let right = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    right.set_hexpand(true);
    right.append(&gtk4::Label::builder().label(crate::i18n::tr("Window Title:")).xalign(0.0).build());
    right.append(&window_row);
    right.append(&assoc_specific);
    right.append(&assoc_sequence);

    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    left.set_hexpand(true);
    left.append(&view);
    let plus = gtk4::Button::with_label(crate::i18n::tr("+"));
    let minus = gtk4::Button::with_label("-");
    plus.set_hexpand(true);
    minus.set_hexpand(true);
    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    controls.set_halign(gtk4::Align::Center);
    controls.set_size_request(160, -1);
    controls.append(&plus);
    controls.append(&minus);
    left.append(&controls);

    let area = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    area.set_vexpand(true);
    area.append(&left);
    area.append(&right);
    page.append(&responsive_row(area));

    // Selection wiring ---------------------------------------------------
    {
        let state = state.clone();
        let selected = selected.clone();
        let syncing = syncing.clone();
        let assoc_window = assoc_window.clone();
        let assoc_specific = assoc_specific.clone();
        let assoc_sequence = assoc_sequence.clone();
        list.connect_row_selected(move |_, row| {
            let index = row.map(|row| row.index() as usize);
            selected.set(index);
            syncing.set(true);
            match index.and_then(|index| state.borrow().autotype_associations.get(index).cloned()) {
                Some((window, sequence)) => {
                    assoc_window.set_text(&window);
                    assoc_specific.set_active(sequence.is_some());
                    assoc_sequence.set_text(sequence.as_deref().unwrap_or(""));
                    assoc_sequence.set_sensitive(sequence.is_some());
                }
                None => {
                    assoc_window.set_text("");
                    assoc_specific.set_active(false);
                    assoc_sequence.set_text("");
                    assoc_sequence.set_sensitive(false);
                }
            }
            syncing.set(false);
        });
    }
    {
        let state = state.clone();
        let selected = selected.clone();
        let syncing = syncing.clone();
        assoc_window.connect_changed(move |entry| {
            if syncing.get() {
                return;
            }
            let Some(index) = selected.get() else { return };
            if let Some(item) = state.borrow_mut().autotype_associations.get_mut(index) {
                item.0 = entry.text().to_string();
            }
        });
    }
    {
        let state = state.clone();
        let selected = selected.clone();
        let syncing = syncing.clone();
        let assoc_sequence = assoc_sequence.clone();
        assoc_specific.connect_toggled(move |check| {
            if syncing.get() {
                return;
            }
            let active = check.is_active();
            assoc_sequence.set_sensitive(active);
            let Some(index) = selected.get() else { return };
            let text = assoc_sequence.text().to_string();
            if let Some(item) = state.borrow_mut().autotype_associations.get_mut(index) {
                item.1 = if active { Some(text) } else { None };
            }
        });
    }
    {
        let state = state.clone();
        let selected = selected.clone();
        let syncing = syncing.clone();
        let assoc_specific = assoc_specific.clone();
        assoc_sequence.connect_changed(move |entry| {
            if syncing.get() || !assoc_specific.is_active() {
                return;
            }
            let Some(index) = selected.get() else { return };
            if let Some(item) = state.borrow_mut().autotype_associations.get_mut(index) {
                item.1 = Some(entry.text().to_string());
            }
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        let selected = selected.clone();
        plus.connect_clicked(move |_| {
            let index = {
                let mut edit = state.borrow_mut();
                edit.autotype_associations
                    .push((String::new(), None));
                edit.autotype_associations.len() - 1
            };
            rebuild_associations(&list, &state, Some(index));
            selected.set(Some(index));
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        let selected = selected.clone();
        minus.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            {
                let mut edit = state.borrow_mut();
                if index < edit.autotype_associations.len() {
                    edit.autotype_associations.remove(index);
                }
            }
            selected.set(None);
            rebuild_associations(&list, &state, None);
        });
    }

    rebuild_associations(&list, state, None);

    page
}

fn rebuild_associations(
    list: &gtk4::ListBox,
    state: &Rc<EditorState>,
    select: Option<usize>,
) {
    list.remove_all();
    let items = state.borrow().autotype_associations.clone();
    for (window, sequence) in &items {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        cell.set_margin_top(3);
        cell.set_margin_bottom(3);
        let title = gtk4::Label::new(Some(if window.is_empty() { "*" } else { window }));
        title.set_xalign(0.0);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        cell.append(&title);
        if let Some(sequence) = sequence {
            let detail = gtk4::Label::new(Some(sequence));
            detail.set_xalign(0.0);
            detail.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            detail.add_css_class("dim-label");
            detail.add_css_class("caption");
            cell.append(&detail);
        }
        row.set_child(Some(&cell));
        list.append(&row);
    }
    if let Some(index) = select {
        if let Some(row) = list.row_at_index(index as i32) {
            list.select_row(Some(&row));
        }
    }
}

// ---------------------------------------------------------------------------
// Page: Browser Integration
// ---------------------------------------------------------------------------

fn page_browser(window: &gtk4::Window, state: &Rc<EditorState>) -> gtk4::Box {
    let page = page_box();

    let note = gtk4::Label::new(Some(
        crate::i18n::tr("These settings affect how the entry behaves with the browser extension."),
    ));
    note.set_xalign(0.0);
    note.set_wrap(true);
    page.append(&note);
    page.append(&section(crate::i18n::tr("General")));

    let hide = check_box(crate::i18n::tr("Hide this entry from the browser extension"));
    let skip = check_box(crate::i18n::tr("Ignore Auto-Submit for this entry"));
    let http_only =
        check_box(crate::i18n::tr("Use this entry only with Basic HTTP Authentication"));
    let never_http =
        check_box(crate::i18n::tr("Do not use this entry with Basic HTTP Authentication"));

    hide.set_active(state.borrow().browser_hide);
    skip.set_active(state.borrow().browser_skip_autosubmit);
    http_only.set_active(state.borrow().browser_http_auth_only);
    never_http.set_active(state.borrow().browser_never_http_auth);
    {
        let state = state.clone();
        hide.connect_toggled(move |check| state.borrow_mut().browser_hide = check.is_active());
    }
    {
        let state = state.clone();
        skip.connect_toggled(move |check| {
            state.borrow_mut().browser_skip_autosubmit = check.is_active();
        });
    }
    {
        let state = state.clone();
        http_only.connect_toggled(move |check| {
            state.borrow_mut().browser_http_auth_only = check.is_active();
        });
    }
    {
        let state = state.clone();
        never_http.connect_toggled(move |check| {
            state.borrow_mut().browser_never_http_auth = check.is_active();
        });
    }
    page.append(&hide);
    page.append(&skip);
    page.append(&http_only);
    page.append(&never_http);

    page.append(&section(crate::i18n::tr("Additional URLs")));

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.add_css_class("boxed-list");
    let view = scrolled(&list, 300);
    let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    let buttons = buttons_column();
    let add = action_button(crate::i18n::tr("Add"));
    let remove = action_button(crate::i18n::tr("Remove"));
    let edit = action_button(crate::i18n::tr("Edit"));
    buttons.append(&add);
    buttons.append(&remove);
    buttons.append(&edit);

    let area = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    area.set_vexpand(true);
    area.append(&view);
    area.append(&buttons);
    page.append(&responsive_area(area, &buttons));

    {
        let selected = selected.clone();
        list.connect_row_selected(move |_, row| {
            selected.set(row.map(|row| row.index() as usize));
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        let window = window.clone();
        add.connect_clicked(move |_| {
            let state = state.clone();
            let list = list.clone();
            let window = window.clone();
            prompt_text(&window, crate::i18n::tr("Additional URL"), "", move |url| {
                if url.trim().is_empty() {
                    return;
                }
                state
                    .borrow_mut()
                    .browser_additional_urls
                    .push(url.trim().to_string());
                rebuild_urls(&list, &state, None);
            });
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        let selected = selected.clone();
        remove.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            {
                let mut edit = state.borrow_mut();
                if index < edit.browser_additional_urls.len() {
                    edit.browser_additional_urls.remove(index);
                }
            }
            selected.set(None);
            rebuild_urls(&list, &state, None);
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        let selected = selected.clone();
        let window = window.clone();
        edit.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            let current = state
                .borrow()
                .browser_additional_urls
                .get(index)
                .cloned()
                .unwrap_or_default();
            let state = state.clone();
            let list = list.clone();
            let window = window.clone();
            prompt_text(&window, crate::i18n::tr("Additional URL"), &current, move |url| {
                if url.trim().is_empty() {
                    return;
                }
                if let Some(item) = state.borrow_mut().browser_additional_urls.get_mut(index) {
                    *item = url.trim().to_string();
                }
                rebuild_urls(&list, &state, Some(index));
            });
        });
    }

    rebuild_urls(&list, state, None);

    page
}

fn rebuild_urls(list: &gtk4::ListBox, state: &Rc<EditorState>, select: Option<usize>) {
    list.remove_all();
    let urls = state.borrow().browser_additional_urls.clone();
    for url in &urls {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let label = gtk4::Label::new(Some(url));
        label.set_xalign(0.0);
        label.set_margin_top(4);
        label.set_margin_bottom(4);
        row.set_child(Some(&label));
        list.append(&row);
    }
    if let Some(index) = select {
        if let Some(row) = list.row_at_index(index as i32) {
            list.select_row(Some(&row));
        }
    }
}

// ---------------------------------------------------------------------------
// Page: Properties
// ---------------------------------------------------------------------------

fn page_properties(state: &Rc<EditorState>) -> gtk4::Box {
    let page = page_box();
    let edit = state.borrow();

    for (label, value) in [
        (crate::i18n::tr("Created in:"), edit.created.clone().unwrap_or_default()),
        (crate::i18n::tr("Modified in:"), edit.modified.clone().unwrap_or_default()),
        (crate::i18n::tr("Accessed at:"), edit.accessed.clone().unwrap_or_default()),
        (crate::i18n::tr("UUID:"), edit.uuid.clone()),
    ] {
        // Label above value rather than a two-column grid: the UUID alone is
        // wider than the editor's 360px floor, and a grid would keep the whole
        // page from ever fitting at that width.
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let name = gtk4::Label::new(Some(label));
        name.set_xalign(0.0);
        name.add_css_class("dim-label");
        name.add_css_class("caption");
        let value_label = gtk4::Label::new(Some(&format_datetime(&value)));
        value_label.set_xalign(0.0);
        value_label.set_selectable(true);
        value_label.set_wrap(true);
        value_label.set_wrap_mode(gtk4::pango::WrapMode::Char);
        row.append(&name);
        row.append(&value_label);
        page.append(&row);
    }
    page.append(&section(crate::i18n::tr("Plugin data")));

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.add_css_class("entry-editor-list");

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("entry-editor-list-header");
    let key_header = gtk4::Label::new(Some(crate::i18n::tr("Key")));
    key_header.set_hexpand(true);
    key_header.set_xalign(0.0);
    let value_header = gtk4::Label::new(Some(crate::i18n::tr("Value")));
    value_header.set_hexpand(true);
    value_header.set_xalign(0.0);
    header.append(&key_header);
    header.append(&value_header);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list_box.add_css_class("card");
    list_box.set_vexpand(true);
    list_box.append(&header);
    list_box.append(&scrolled(&list, 260));

    let buttons = buttons_column();
    let remove = action_button(crate::i18n::tr("Remove"));
    buttons.append(&remove);
    buttons.append(&spacer());

    let area = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    area.set_vexpand(true);
    area.append(&list_box);
    area.append(&buttons);
    page.append(&responsive_area(area, &buttons));

    let selected: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    drop(edit);
    {
        let selected = selected.clone();
        list.connect_row_selected(move |_, row| {
            selected.set(row.map(|row| row.index() as usize));
        });
    }
    {
        let state = state.clone();
        let list = list.clone();
        remove.connect_clicked(move |_| {
            let Some(index) = selected.get() else { return };
            {
                let mut edit = state.borrow_mut();
                if index < edit.plugin_data.len() {
                    edit.plugin_data.remove(index);
                }
            }
            rebuild_plugins(&list, &state, None);
        });
    }

    rebuild_plugins(&list, state, None);
    page
}

fn rebuild_plugins(
    list: &gtk4::ListBox,
    state: &Rc<EditorState>,
    select: Option<usize>,
) {
    list.remove_all();
    let items = state.borrow().plugin_data.clone();
    for (key, value) in &items {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(true);
        let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        let key_label = gtk4::Label::new(Some(key));
        key_label.set_xalign(0.0);
        key_label.set_hexpand(true);
        let value_label = gtk4::Label::new(Some(value));
        value_label.set_xalign(0.0);
        value_label.set_hexpand(true);
        cell.append(&key_label);
        cell.append(&value_label);
        row.set_child(Some(&cell));
        list.append(&row);
    }
    if let Some(index) = select {
        if let Some(row) = list.row_at_index(index as i32) {
            list.select_row(Some(&row));
        }
    }
}

// ---------------------------------------------------------------------------
// Dialog helpers
// ---------------------------------------------------------------------------

fn prompt_text(
    window: &gtk4::Window,
    heading: &str,
    initial: &str,
    on_ok: impl Fn(String) + 'static,
) {
    let dialog = adw::AlertDialog::builder().heading(heading).build();
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_margin_top(8);
    entry.set_margin_bottom(8);
    entry.set_margin_start(8);
    entry.set_margin_end(8);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let entry2 = entry.clone();
    let dialog2 = dialog.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "ok" {
            on_ok(entry2.text().to_string());
        }
        dialog2.close();
    });
    dialog.present(Some(window));
}

fn choose_file(
    window: &gtk4::Window,
    title: &str,
    save: bool,
    on_path: impl Fn(std::path::PathBuf) + 'static,
) {
    let dialog = gtk4::FileDialog::builder().title(title).build();
    let callback = Rc::new(move |result: Result<gio::File, glib::Error>| {
        if let Ok(file) = result {
            if let Some(path) = file.path() {
                on_path(path);
            }
        }
    });
    if save {
        dialog.save(
            Some(window),
            None::<&gio::Cancellable>,
            move |result| callback(result),
        );
    } else {
        dialog.open(
            Some(window),
            None::<&gio::Cancellable>,
            move |result| callback(result),
        );
    }
}

fn save_attachment_data(window: &gtk4::Window, name: &str, data: &[u8]) {
    let dialog = gtk4::FileDialog::builder()
        .title(crate::i18n::tr("Save attachment"))
        .initial_name(name)
        .build();
    let data = data.to_vec();
    dialog.save(
        Some(window),
        None::<&gio::Cancellable>,
        move |result| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    let _ = std::fs::write(path, &data);
                }
            }
        },
    );
}

fn open_attachment_data(_window: &gtk4::Window, name: &str, data: &[u8]) {
    let dir = std::env::temp_dir().join(format!("keepassgtk-attachments-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(name);
    if std::fs::write(&path, data).is_ok() {
        let _ = std::process::Command::new("xdg-open").arg(&path).spawn();
    }
}

fn attachment_bytes(state: &Rc<EditorState>, index: usize) -> Option<Vec<u8>> {
    let edit = state.borrow();
    let item = edit.attachments.get(index)?;
    if let Some(data) = &item.data {
        return Some(data.clone());
    }
    db::attachment_data(&edit.uuid, &item.name)
}

fn show_toast_icon_hint(window: &gtk4::Window) {
    let dialog = adw::AlertDialog::builder()
        .heading(crate::i18n::tr("Favicon"))
        .body(crate::i18n::tr("The favicon has been downloaded and will be used as a custom icon upon saving."))
        .build();
    dialog.add_response("ok", crate::i18n::tr("OK"));
    dialog.set_close_response("ok");
    dialog.present(Some(window));
}

// ---------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------

fn human_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} kB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_datetime(value: &str) -> String {
    let mut parts = value.split_whitespace();
    let (Some(date), Some(time)) = (parts.next(), parts.next()) else {
        return value.to_string();
    };
    let pieces: Vec<&str> = date.split('-').collect();
    if pieces.len() != 3 {
        return value.to_string();
    }
    let time = if time.len() >= 5 { &time[..5] } else { time };
    format!("{}/{}/{} {}", pieces[2], pieces[1], pieces[0], time)
}

fn normalize_expiry(value: &str) -> String {
    let value = value.trim();
    let Some((date, time)) = value.split_once(' ') else {
        return value.to_string();
    };
    let pieces: Vec<&str> = date.split('/').collect();
    if pieces.len() < 3 {
        return value.to_string();
    }
    let (Ok(day), Ok(month), Ok(year)) = (
        pieces[0].parse::<u32>(),
        pieces[1].parse::<u32>(),
        pieces[2].parse::<i32>(),
    ) else {
        return value.to_string();
    };
    let time = if time.len() == 5 {
        format!("{time}:00")
    } else {
        time.to_string()
    };
    format!("{year:04}-{month:02}-{day:02} {time}")
}

fn preset_date(days: i32, months: i32, years: i32) -> Option<String> {
    let now = glib::DateTime::now_local().ok()?;
    let date = if days != 0 {
        now.add_days(days)
    } else if months != 0 {
        now.add_months(months)
    } else if years != 0 {
        now.add_years(years)
    } else {
        Ok(now)
    }
    .ok()?;
    date.format("%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|value| value.to_string())
}

fn rgba_hex(color: &gtk4::gdk::RGBA) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (color.red() * 255.0).round() as u8,
        (color.green() * 255.0).round() as u8,
        (color.blue() * 255.0).round() as u8
    )
}

fn rgba_from_hex(value: &str) -> gtk4::gdk::RGBA {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() >= 6 {
        let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
        let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
        let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
        gtk4::gdk::RGBA::new(
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            1.0,
        )
    } else {
        gtk4::gdk::RGBA::new(0.0, 0.0, 0.0, 1.0)
    }
}

/// Fetch `<origin>/favicon.ico` with curl. Returns the raw bytes on success.
pub(crate) fn download_favicon(url: &str) -> Option<Vec<u8>> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let origin = if let Some(split) = url.find("://") {
        let rest = &url[split + 3..];
        let authority = rest.split('/').next().unwrap_or(rest);
        format!("{}://{}", &url[..split], authority)
    } else {
        format!("http://{url}")
    };
    let target = format!("{origin}/favicon.ico");
    let path = std::env::temp_dir().join(format!(
        "keepassgtk-favicon-{}.ico",
        std::process::id()
    ));
    let status = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "8", "-o"])
        .arg(&path)
        .arg(&target)
        .status()
        .ok()?;
    let data = if status.success() {
        std::fs::read(&path).ok()
    } else {
        None
    };
    let _ = std::fs::remove_file(&path);
    data.filter(|bytes| !bytes.is_empty())
}

