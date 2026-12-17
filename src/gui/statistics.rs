//! Database reports page, modeled on KeePassXC's "Database Reports". It
//! replaces the main view inside the application window.
//!
//! Five pages share the same sidebar/action-bar chrome as the other pages:
//! statistics, health check, access keys (passkeys), browser statistics and
//! the Have I Been Pwned report.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::core::db;

fn page_meta() -> [(&'static str, &'static str, &'static str); 5] {
    [
    (
        "statistics",
        crate::i18n::tr("Statistics"),
        "view-grid-symbolic",
    ),
    (
        "health",
        crate::i18n::tr("Health Check"),
        "security-high-symbolic",
    ),
    (
        "passkeys",
        crate::i18n::tr("Passkeys"),
        "channel-secure-symbolic",
    ),
    (
        "browser",
        crate::i18n::tr("Browser Statistics"),
        "web-browser-symbolic",
    ),
    ("hibp", "HIBP", "network-wired-symbolic"),
    ]
}

const HIBP_TEXT: &str = "WARNING: This report requires sending information to the online service Have I Been Pwned (https://haveibeenpwned.com). If you continue, the passwords in the database will be hashed and the first five characters of those hashes will be sent securely to this service. Your database remains secure and cannot be reconstructed from this information. However, the number of passwords sent and your IP address will be exposed to this service.";

/// Builds the database reports page that replaces the main view inside the
/// application window. `on_close` returns to the main view.
pub fn build(parent: &impl IsA<gtk4::Window>, on_close: Rc<dyn Fn()>) -> gtk4::Widget {
    build_at(parent, on_close, "statistics")
}

/// Same as [`build`], starting on the page named `initial` (`statistics`,
/// `health`, `passkeys`, `browser` or `hibp`).
pub fn build_at(
    _parent: &impl IsA<gtk4::Window>,
    on_close: Rc<dyn Fn()>,
    initial: &str,
) -> gtk4::Widget {
    let Some((report, rows)) = db::reports() else {
        return gtk4::Box::new(gtk4::Orientation::Vertical, 0).upcast();
    };

    let sidebar = crate::gui::page::nav_list();

    let stack = gtk4::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_transition_type(gtk4::StackTransitionType::None);

    let pages: Vec<gtk4::Widget> = vec![
        statistics_page(&report).upcast(),
        health_page(&rows).upcast(),
        passkeys_page(&rows).upcast(),
        browser_page(&rows).upcast(),
        hibp_page().upcast(),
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

    let actionbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actionbar.set_halign(gtk4::Align::End);
    actionbar.set_hexpand(true);
    actionbar.set_margin_top(9);
    actionbar.set_margin_bottom(9);
    actionbar.set_margin_start(14);
    actionbar.set_margin_end(14);
    let close = gtk4::Button::with_label(crate::i18n::tr("Close"));
    actionbar.append(&close);
    {
        let on_close = on_close.clone();
        close.connect_clicked(move |_| on_close());
    }

    let bar_holder = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    bar_holder.add_css_class("entry-editor-actionbar");
    bar_holder.append(&actionbar);

    let initial_index = page_meta()
        .iter()
        .position(|(name, _, _)| *name == initial)
        .unwrap_or(0);
    stack.set_visible_child_name(page_meta()[initial_index].0);
    if let Some(row) = sidebar.row_at_index(initial_index as i32) {
        sidebar.select_row(Some(&row));
    }

    crate::gui::page::split(
        crate::i18n::tr("Database Statistics"),
        &sidebar,
        &stack,
        on_close,
        Some(bar_holder.upcast_ref()),
        None,
    )
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn page_box() -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    page.add_css_class("entry-editor-page");
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);
    page
}

fn hint_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    // Wrap so a long hint does not force the whole report page to a wide
    // minimum size; wrapped labels report the widest word as their minimum.
    label.set_wrap(true);
    label.add_css_class("caption");
    label.add_css_class("report-hint");
    label
}

fn cell_label(text: &str, width: i32, expand: bool) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_hexpand(expand);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    label.set_margin_end(8);
    if width > 0 {
        // A maximum, not a fixed width: the column keeps its preferred size on
        // wide windows but is allowed to shrink and ellipsize on narrow ones.
        label.set_max_width_chars(width);
    }
    label
}

fn table_header(columns: &[(&str, i32, bool)]) -> gtk4::Box {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("entry-editor-list-header");
    for (text, width, expand) in columns {
        let label = gtk4::Label::new(Some(text));
        label.set_xalign(0.0);
        label.set_hexpand(*expand);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        label.set_margin_end(8);
        if *width > 0 {
            label.set_max_width_chars(*width);
        }
        header.append(&label);
    }
    header
}

fn new_list() -> gtk4::ListBox {
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.add_css_class("entry-editor-list");
    list
}

fn clear(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// Group a table header and its rows into a single libadwaita card.
fn table_card(header: Option<gtk4::Box>, list: &gtk4::ListBox) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("card");
    if let Some(header) = header {
        card.append(&header);
    }
    card.append(&table_scroll(list));
    card
}

/// Check button whose label can wrap. The label of `CheckButton::with_label`
/// never wraps, so a long sentence would force a wide minimum size on the
/// whole page instead of reflowing on narrow windows.
fn check_label(text: &str) -> gtk4::CheckButton {
    let check = gtk4::CheckButton::new();
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_xalign(0.0);
    check.set_child(Some(&label));
    check.update_property(&[gtk4::accessible::Property::Label(text)]);
    check
}

fn table_scroll(list: &gtk4::ListBox) -> gtk4::ScrolledWindow {
    let view = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(list)
        .vexpand(true)
        .build();
    view.set_hexpand(true);
    view.set_vexpand(true);
    view
}

// ---------------------------------------------------------------------------
// Page: Statistics
// ---------------------------------------------------------------------------

fn statistics_page(report: &db::DatabaseReport) -> gtk4::Box {
    let page = page_box();

    let list = new_list();
    let entries: Vec<(String, String, Option<&str>)> = vec![
        (crate::i18n::tr("Database name").into(), report.name.clone(), None),
        (crate::i18n::tr("Description").into(), report.description.clone(), None),
        (crate::i18n::tr("Location").into(), report.location.clone(), None),
        (crate::i18n::tr("Database created").into(), report.created.clone(), None),
        (crate::i18n::tr("Last saved on").into(), report.last_saved.clone(), None),
        (
            crate::i18n::tr("Unsaved changes").into(),
            if report.unsaved_changes { crate::i18n::tr("yes") } else { crate::i18n::tr("no") }.into(),
            None,
        ),
        (crate::i18n::tr("Number of groups").into(), report.groups.to_string(), None),
        (crate::i18n::tr("Number of entries").into(), report.entries.to_string(), None),
        (
            crate::i18n::tr("Number of expired entries").into(),
            report.expired.to_string(),
            None,
        ),
        (
            crate::i18n::tr("Unique passwords").into(),
            report.unique_passwords.to_string(),
            None,
        ),
        (
            crate::i18n::tr("Duplicate passwords").into(),
            report.non_unique_passwords.to_string(),
            Some(crate::i18n::tr("Passwords used by more than one entry")),
        ),
        (
            crate::i18n::tr("Maximum password reuse").into(),
            report.max_reuse.to_string(),
            Some(crate::i18n::tr("Maximum number of times the same password is used")),
        ),
        (
            crate::i18n::tr("Number of short passwords").into(),
            report.short_passwords.to_string(),
            Some(crate::i18n::tr("Passwords with fewer than 8 characters")),
        ),
        (
            crate::i18n::tr("Number of weak passwords").into(),
            report.weak_passwords.to_string(),
            Some(crate::i18n::tr("Passwords with estimated entropy below 50 bits")),
        ),
        (
            crate::i18n::tr("Entries excluded from reports").into(),
            report.excluded.to_string(),
            None,
        ),
        (
            crate::i18n::tr("Average password length").into(),
            crate::i18n::tr_fmt(
                "{} characters",
                &[report.average_length.to_string()],
            ),
            None,
        ),
    ];

    for (label, value, tooltip) in entries {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(false);
        row.set_selectable(false);
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        line.set_margin_top(5);
        line.set_margin_bottom(5);
        line.set_margin_start(8);
        line.set_margin_end(8);
        let name = gtk4::Label::new(Some(&label));
        name.set_xalign(0.0);
        name.set_max_width_chars(32);
        name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        name.add_css_class("entry-editor-label");
        let value = gtk4::Label::new(Some(&value));
        value.set_xalign(0.0);
        value.set_selectable(true);
        value.set_hexpand(true);
        value.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        line.append(&name);
        line.append(&value);
        if let Some(tooltip) = tooltip {
            let icon = gtk4::Image::from_icon_name("dialog-information-symbolic");
            icon.set_pixel_size(14);
            icon.set_tooltip_text(Some(tooltip));
            line.append(&icon);
        }
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        line.append(&spacer);
        row.set_child(Some(&line));
        list.append(&row);
    }

    page.append(&table_card(None, &list));
    page.append(&hint_label(
        crate::i18n::tr("Hover over the error icons for more information."),
    ));
    page
}

// ---------------------------------------------------------------------------
// Page: Health Check
// ---------------------------------------------------------------------------

fn health_page(rows: &[db::ReportEntry]) -> gtk4::Box {
    let page = page_box();

    let header = table_header(&[
        ("", 3, false),
        (crate::i18n::tr("Title"), 28, false),
        (crate::i18n::tr("Path"), 20, false),
        (crate::i18n::tr("Score"), 10, false),
        (crate::i18n::tr("Reason"), 0, true),
    ]);


    let list = new_list();
    let show_expired = Rc::new(Cell::new(false));

    let rebuild: Rc<dyn Fn()> = {
        let list = list.clone();
        let rows: Vec<db::ReportEntry> = rows
            .iter()
            .filter(|row| row.score < 0)
            .cloned()
            .collect();
        let show_expired = show_expired.clone();
        Rc::new(move || {
            clear(&list);
            for row in &rows {
                if row.expired && !show_expired.get() {
                    continue;
                }
                let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                line.set_margin_top(4);
                line.set_margin_bottom(4);
                line.set_margin_start(8);
                line.set_margin_end(8);

                let marker = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                marker.set_width_request(24);
                let icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("report-warning");
                marker.append(&icon);
                line.append(&marker);

                let title = cell_label(&row.title, 28, false);
                title.set_tooltip_text(Some(&row.title));
                let path = cell_label(&row.path, 20, false);
                let score = cell_label(&row.score.to_string(), 10, false);
                let reason_text = row.reasons.join("\n");
                let reason = cell_label(&reason_text, 0, true);
                reason.set_wrap(true);
                reason.set_ellipsize(gtk4::pango::EllipsizeMode::None);
                reason.set_tooltip_text(Some(&reason_text));
                line.append(&title);
                line.append(&path);
                line.append(&score);
                line.append(&reason);

                let list_row = gtk4::ListBoxRow::new();
                list_row.set_child(Some(&line));
                list.append(&list_row);
            }
        })
    };
    rebuild();
    page.append(&table_card(Some(header), &list));

    let expired = check_label(crate::i18n::tr("Show expired entries"));
    {
        let show_expired = show_expired.clone();
        let rebuild = rebuild.clone();
        expired.connect_toggled(move |check| {
            show_expired.set(check.is_active());
            rebuild();
        });
    }
    page.append(&expired);
    page.append(&hint_label(
        crate::i18n::tr("Hover over the reason to show additional details. Double-click entries to edit."),
    ));
    page
}

// ---------------------------------------------------------------------------
// Page: Passkeys
// ---------------------------------------------------------------------------

fn passkeys_page(rows: &[db::ReportEntry]) -> gtk4::Box {
    let page = page_box();

    let header = table_header(&[
        (crate::i18n::tr("Title"), 26, false),
        (crate::i18n::tr("Path"), 20, false),
        (crate::i18n::tr("Username"), 24, false),
        (crate::i18n::tr("Relying party"), 24, false),
        (crate::i18n::tr("URLs"), 0, true),
    ]);


    let list = new_list();
    for row in rows.iter().filter(|row| row.passkey) {
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        line.set_margin_top(5);
        line.set_margin_bottom(5);
        line.set_margin_start(8);
        line.set_margin_end(8);
        for (text, width, expand) in [
            (row.title.as_str(), 26, false),
            (row.path.as_str(), 20, false),
            (row.username.as_str(), 24, false),
            (row.relying_party.as_str(), 24, false),
            (row.url.as_str(), 0, true),
        ] {
            let label = cell_label(text, width, expand);
            if !text.is_empty() {
                label.set_tooltip_text(Some(text));
            }
            line.append(&label);
        }
        let list_row = gtk4::ListBoxRow::new();
        list_row.set_child(Some(&line));
        list.append(&list_row);
    }
    page.append(&table_card(Some(header), &list));
    page.append(&hint_label(crate::i18n::tr(
        "Only entries that store a passkey credential are listed here.",
    )));
    page
}

// ---------------------------------------------------------------------------
// Page: Browser statistics
// ---------------------------------------------------------------------------

fn browser_page(rows: &[db::ReportEntry]) -> gtk4::Box {
    let page = page_box();

    let header = table_header(&[
        (crate::i18n::tr("Title"), 38, false),
        (crate::i18n::tr("Path"), 20, false),
        (crate::i18n::tr("URL"), 0, true),
    ]);


    let list = new_list();
    let show_expired = Rc::new(Cell::new(false));

    let rebuild: Rc<dyn Fn()> = {
        let list = list.clone();
        let rows: Vec<db::ReportEntry> = rows
            .iter()
            .filter(|row| !row.url.is_empty() || row.browser_settings)
            .cloned()
            .collect();
        let show_expired = show_expired.clone();
        Rc::new(move || {
            clear(&list);
            for row in &rows {
                if row.expired && !show_expired.get() {
                    continue;
                }
                let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                line.set_margin_top(5);
                line.set_margin_bottom(5);
                line.set_margin_start(8);
                line.set_margin_end(8);
                let title = cell_label(&row.title, 28, false);
                title.set_tooltip_text(Some(&row.title));
                let path = cell_label(&row.path, 20, false);
                let url = cell_label(&row.url, 0, true);
                url.set_tooltip_text(Some(&row.url));
                line.append(&title);
                line.append(&path);
                line.append(&url);
                let list_row = gtk4::ListBoxRow::new();
                list_row.set_child(Some(&line));
                list.append(&list_row);
            }
        })
    };
    rebuild();
    page.append(&table_card(Some(header), &list));

    let expired = check_label(crate::i18n::tr("Show expired entries"));
    {
        let show_expired = show_expired.clone();
        let rebuild = rebuild.clone();
        expired.connect_toggled(move |check| {
            show_expired.set(check.is_active());
            rebuild();
        });
    }
    page.append(&expired);
    page.append(&hint_label(crate::i18n::tr("Click entries to change")));
    page
}

// ---------------------------------------------------------------------------
// Page: HIBP
// ---------------------------------------------------------------------------

fn hibp_page() -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    page.set_vexpand(true);
    page.set_valign(gtk4::Align::Center);
    page.set_halign(gtk4::Align::Center);

    let text = gtk4::Label::new(Some(crate::i18n::tr(HIBP_TEXT)));
    text.set_wrap(true);
    text.set_max_width_chars(72);
    text.set_justify(gtk4::Justification::Fill);
    text.set_xalign(0.0);
    text.set_margin_start(24);
    text.set_margin_end(24);
    page.append(&text);

    let button = gtk4::Button::with_label(crate::i18n::tr("Run Online Analysis"));
    button.set_halign(gtk4::Align::Center);
    button.set_margin_top(20);
    button.connect_clicked(|_| {
        let launcher = gtk4::UriLauncher::new("https://haveibeenpwned.com/Passwords");
        launcher.launch(
            None::<&gtk4::Window>,
            None::<&gtk4::gio::Cancellable>,
            |_| {},
        );
    });
    page.append(&button);
    page
}

