//! Application-wide CSS.

use std::cell::RefCell;
use std::sync::OnceLock;

use gtk4::gio;
use gtk4::gio::prelude::*;

static INSTALLED: OnceLock<()> = OnceLock::new();

const CSS: &str = r#"
/* Palette -------------------------------------------------------------- */

/* The accent comes from org.gnome.desktop.interface accent-color at runtime
   (see `accent_rule`), so no accent color is hardcoded here. */

/* Header bar button cards ---------------------------------------------- */

.header-groups {
  margin: 2px 0;
}

.header-group {
  background-color: alpha(@window_fg_color, 0.08);
  border-radius: 9px;
  padding: 2px;
}

.header-group button {
  background: transparent;
  border: none;
  box-shadow: none;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border-radius: 7px;
  color: @window_fg_color;
}

.header-group button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.header-group button:checked {
  background-color: alpha(@window_fg_color, 0.14);
}

/* URL split button: copy (left) + open-in-browser menu (right) -------- */

.header-group .url-split > button {
  border-radius: 7px 0 0 7px;
  padding: 0 6px 0 8px;
}

.header-group .url-split .split-chevron {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
  margin: 0;
  border-radius: 0 7px 7px 0;
}

.header-group .url-split .split-chevron button {
  border-radius: 0 7px 7px 0;
  border-left: 1px solid alpha(@window_fg_color, 0.18);
  min-width: 16px;
  padding: 0 1px;
}

.header-group .url-split button.split-chevron {
  border-left: 1px solid alpha(@window_fg_color, 0.18);
  min-width: 16px;
  padding: 0 1px;
}

/* "Open" split button ------------------------------------------------ */

.open-pill {
  background-color: alpha(@window_fg_color, 0.12);
  border-radius: 8px;
  min-height: 32px;
}

.open-pill .open-button,
.open-pill .open-chevron button {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  min-height: 30px;
  border-radius: 8px;
  color: @window_fg_color;
  padding: 0 8px;
}

.open-pill .open-button {
  padding: 0 7px;
  border-radius: 8px 0 0 8px;
}

.open-pill .open-chevron {
  background: transparent;
  border: none;
  box-shadow: none;
  padding: 0;
  margin: 0;
}

.open-pill .open-chevron button {
  border-left: 1px solid alpha(@window_fg_color, 0.14);
  border-radius: 0 8px 8px 0;
  padding: 0 3px;
}

.open-pill .open-button:hover,
.open-pill .open-chevron button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

/* Sandwich menu: header bar groups, one per line ---------------------- */

.app-menu .header-group {
  min-height: 0;
}

.app-menu .menu-row,
.app-menu .menu-row button {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  border-radius: 7px;
  min-height: 0;
  padding: 0;
}

.app-menu .menu-row:hover,
.app-menu .menu-row button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.app-menu .menu-subrow {
  background: transparent;
  border: none;
  box-shadow: none;
  border-radius: 7px;
  min-height: 0;
  padding: 5px 8px;
}

.app-menu .menu-subrow:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.app-menu .menu-row label,
.app-menu .menu-subrow label {
  font-weight: 400;
}

.app-menu .menu-group-label {
  font-size: 12px;
  font-weight: 600;
  opacity: 0.62;
}

/* Locked / unlock screen ------------------------------------------------ */

.db-title {
  font-weight: 700;
  font-size: 14px;
}

.unlock-heading {
  font-weight: 700;
  font-size: 14px;
}

.unlock-field {
  background-color: alpha(@window_fg_color, 0.08);
  border-radius: 10px;
  padding: 6px 8px 6px 14px;
  min-height: 40px;
}

.unlock-field:focus-within {
  box-shadow: inset 0 0 0 2px var(--accent-bg-color);
}

.unlock-field entry {
  background: transparent;
  border: none;
  box-shadow: none;
  outline: none;
  padding: 0 6px;
  font-size: 15px;
  min-height: 32px;
}

.unlock-field entry:focus {
  box-shadow: none;
}

.unlock-field button {
  background: transparent;
  border: none;
  box-shadow: none;
  min-width: 32px;
  min-height: 32px;
  padding: 0;
  border-radius: 8px;
}

.unlock-field button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.unlock-section {
  font-weight: 700;
  font-size: 14px;
}

.credential-card {
  padding: 0;
}

.credential-row {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 4px 10px;
  border-radius: 8px;
  min-height: 0;
}

.credential-row:hover {
  background-color: alpha(@window_fg_color, 0.07);
}

.credential-row:focus {
  outline: none;
  box-shadow: none;
}

.credential-icon {
  opacity: 0.85;
}

.credential-title {
  font-weight: 600;
  font-size: 14px;
}

.credential-subtitle {
  font-size: 12px;
  opacity: 0.62;
}

.unlock-button {
  background-color: var(--accent-bg-color);
  color: var(--accent-fg-color);
  border-radius: 9999px;
  padding: 9px 26px;
  font-weight: 600;
  font-size: 14px;
  min-height: 27px;
}

.unlock-button:hover {
  background-color: var(--accent-bg-color);
  filter: brightness(1.08);
}

.unlock-button:active {
  background-color: var(--accent-bg-color);
  opacity: 0.9;
}

/* Recent databases popover --------------------------------------------- */

popover.recent-popover > contents {
  background-color: @popover_bg_color;
  border-radius: 12px;
  padding: 0;
}

.recent-header {
  font-weight: 700;
  font-size: 12px;
  opacity: 0.55;
}

.recent-item-button {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
  min-height: 0;
}

.recent-item {
  background-color: alpha(@window_fg_color, 0.10);
  border-radius: 8px;
  padding: 5px 12px;
  min-height: 22px;
}

.recent-item-button:hover .recent-item {
  background-color: alpha(@window_fg_color, 0.16);
}

.recent-item-button:focus {
  outline: none;
  box-shadow: none;
}

.recent-empty {
  font-size: 12px;
  opacity: 0.55;
  padding: 2px 10px 4px;
}

.recent-clear-button {
  min-height: 26px;
  padding: 0;
  border-radius: 8px;
}

.recent-clear-button label {
  font-size: 13px;
}

/* Sidebar ------------------------------------------------------------- */

/* Entries list uses Adw/GTK's navigation-sidebar style, like Secrets:
   rounded 9px rows, subtle gray selection and 7% hover tint. */
.sidebar-entries {
  background: transparent;
}

.sidebar-entries > row {
  padding: 0;
}

.sidebar-entry {
  min-height: 40px;
}

.sidebar-entry-title {
  font-weight: 700;
  font-size: 14px;
}

.sidebar-entry-username {
  font-size: 12px;
  opacity: 0.62;
}

/* Entry and group icons are shown as plain symbols, without the circular
   colored background Secrets used. */
image.colored {
}

.entry-color-blue {
  --accent-bg-color: var(--blue-4);
  --accent-fg-color: white;
}

.entry-color-green {
  --accent-bg-color: var(--green-4);
  --accent-fg-color: white;
}

.entry-color-yellow {
  --accent-bg-color: var(--yellow-4);
  --accent-fg-color: rgb(0 0 0 / 80%);
}

.entry-color-orange {
  --accent-bg-color: var(--orange-4);
  --accent-fg-color: white;
}

.entry-color-red {
  --accent-bg-color: var(--red-4);
  --accent-fg-color: white;
}

.entry-color-purple {
  --accent-bg-color: var(--purple-4);
  --accent-fg-color: white;
}

.entry-color-brown {
  --accent-bg-color: var(--brown-4);
  --accent-fg-color: white;
}

/* Neutral circular icon used for groups, as in Secrets. */
image.colored.white {
  --accent-bg-color: color-mix(in srgb, currentColor 15%, transparent);
  --accent-fg-color: inherit;
}

/* Groups list in the sidebar, matching Secrets' navigation-sidebar rows */
.sidebar-groups-scroll {
  background: transparent;
}

.sidebar-groups {
  background: transparent;
  padding: 6px;
}

.sidebar-groups > row {
  background: transparent;
  border-radius: 9px;
  margin: 1px 0;
}

.sidebar-groups > row:hover {
  background-color: alpha(@window_fg_color, 0.05);
}

.sidebar-groups > row:selected,
.sidebar-groups > row:selected:hover {
  background-color: alpha(@window_fg_color, 0.10);
  color: @window_fg_color;
}

.sidebar-groups > row:focus,
.sidebar-groups > row:focus-within {
  outline: none;
  box-shadow: none;
}

.sidebar-group-title {
  font-weight: 600;
  font-size: 14px;
}

/* Multi-selection action bar at the bottom of the sidebar --------------- */

.selection-bar {
  border-top: 1px solid alpha(@window_fg_color, 0.12);
  background-color: alpha(@window_fg_color, 0.03);
  padding: 4px 6px;
}

.selection-bar button {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border-radius: 7px;
}

.selection-bar button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.selection-count {
  font-size: 12px;
  opacity: 0.62;
  padding-left: 6px;
}

/* Inline search entry in the sidebar header bar, modeled on Bazaar's
   search box: a rounded pill with the search icon, the text and an optional
   filter button at the end. */
.header-search {
  margin: 0;
}

.search-box {
  outline: 0 solid transparent;
  outline-offset: 6px;
  transition-property: outline, outline-offset;
  transition-duration: 200ms;
  padding: 0 12px;
  border-radius: 9999px;
  background-color: var(--card-bg-color);
}

.search-box:focus-within {
  outline-color: color-mix(in srgb, var(--accent-color), transparent);
  outline-offset: 0;
  outline-width: 2px;
}

.search-box.hide-focus:focus-within {
  outline-color: transparent;
}

.search-box > text > placeholder {
  opacity: 0.55;
}

.searchbar-button {
  min-height: 24px;
  min-width: 24px;
  padding: 0;
  margin: 0 2px;
  border-radius: 9999px;
}

.search-filter {
  font-size: 13px;
}

/* GtkSearchEntry inside the pill: it must not draw its own frame. The blue
   focus ring belongs to `.search-box` (the outermost widget), so the inner
   entry and its text node stay completely transparent, including on focus. */
entry.inline-search,
entry.inline-search > text,
entry.inline-search:focus,
entry.inline-search:focus-within,
entry.inline-search > text:focus,
entry.inline-search > text:focus-within {
  background: transparent;
  background-image: none;
  box-shadow: none;
  border: none;
  outline: none;
  outline-width: 0;
}

entry.inline-search {
  padding: 0 2px;
  min-height: 26px;
}

/* The pencil libadwaita adds to every editable row only wastes space here. */
row.entry > box.header > .editable-area > image.edit-icon {
  min-width: 0;
  min-height: 0;
  padding: 0;
  margin: 0;
  opacity: 0;
}

/* Color swatches in the entry editor are drawn as filled circles by
   `color_circle()`. The button itself stays flat and its hover highlight is
   round, so only the swatch is visible. */
.color-circle-button {
  min-width: 26px;
  min-height: 26px;
  padding: 0;
  border-radius: 9999px;
}

/* Icon picker grid (GtkGridView over every symbolic icon). */
.entry-editor-icon-grid > child {
  padding: 2px;
  border-radius: 6px;
}

.entry-editor-icon-grid > child:hover {
  background-color: alpha(@window_fg_color, 0.07);
}

.entry-editor-icon-grid > child:selected {
  background-color: alpha(@window_fg_color, 0.12);
}

.entry-editor-icon-grid {
  background: transparent;
  border: none;
}

.selection-check {
  margin: 0 2px;
}

/* Entry editor --------------------------------------------------------- */

.entry-editor-preferences {
  background-color: transparent;
}

.entry-editor-preferences > scrolledwindow > viewport {
  padding-bottom: 12px;
}

.entry-editor-page {
  padding: 6px 6px 10px;
}

.entry-editor-field-button {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  margin: 0 2px;
  border-radius: 6px;
}

.entry-editor-label {
  color: alpha(@window_fg_color, 0.92);
}

/* Icon picker (Secrets' icon-flowbox look) */
.entry-editor-icon-flow flowboxchild {
  border-radius: 9px;
  transition: background-color 150ms ease;
}

.entry-editor-icon-flow flowboxchild:hover {
  background-color: alpha(@window_fg_color, 0.07);
}

.entry-editor-icon-flow flowboxchild:selected {
  background-color: alpha(@window_fg_color, 0.10);
}

.report-warning {
  color: #e01b24;
}

.report-hint {
  font-style: italic;
}

.entry-editor-list {
  background: transparent;
  border: none;
  border-radius: 0;
}

.entry-editor-list row {
  border-bottom: 1px solid alpha(@window_fg_color, 0.10);
}

.entry-editor-list row:last-child {
  border-bottom: none;
}

.entry-editor-list row.activatable:hover {
  background-color: alpha(@window_fg_color, 0.04);
}

.entry-editor-list-header {
  padding: 6px 12px;
  background-color: transparent;
  border: none;
  border-bottom: 1px solid alpha(@window_fg_color, 0.10);
  border-radius: 0;
}

.entry-editor-list-header > label {
  font-size: smaller;
  font-weight: 600;
  color: alpha(@window_fg_color, 0.65);
}

.entry-editor-icon-flow {
  background: transparent;
  border: none;
}

/* The icon picker uses a Paned only to let the symbolic and favicon areas
   be resized; its horizontal handle line would read as a stray separator
   between the two cards, so keep the drag area but draw nothing. */
.entry-editor-icon-paned > separator {
  min-height: 6px;
  background: none;
  box-shadow: none;
}

.entry-editor-icon-button {
  min-width: 16px;
  min-height: 16px;
  padding: 2px;
  border-radius: 6px;
  background: transparent;
  border: 1px solid transparent;
  box-shadow: none;
}

.entry-editor-icon-button:checked {
  background-color: color-mix(in srgb, var(--accent-bg-color) 30%, transparent);
  border-color: var(--accent-bg-color);
}

.entry-editor-icon-button:hover {
  background-color: alpha(@window_fg_color, 0.10);
}

.entry-editor-actionbar {
  border-top: 1px solid alpha(@window_fg_color, 0.12);
  background-color: alpha(@window_fg_color, 0.03);
}

.entry-editor-notes {
  border: none;
}

.entry-editor-notes-text,
.entry-editor-notes-text > text {
  background: transparent;
}

/* Tree views used inside a card should not paint their own background. */
.card treeview.view {
  background: transparent;
}

.db-settings-warning {
  background-color: #f6c40e;
  color: #1a1a1a;
  padding: 9px 14px;
  border-radius: 0;
  font-weight: 500;
}
"#;

/// Known system accent colors, mapped to libadwaita's palette variables.
///
/// The first field is the `org.gnome.desktop.interface accent-color` value,
/// the second the CSS variable holding that color, and the third the matching
/// foreground color (yellow is the only accent that needs dark text).
const ACCENTS: &[(&str, &str, &str)] = &[
    ("blue", "--accent-blue", "white"),
    ("teal", "--accent-teal", "white"),
    ("green", "--accent-green", "white"),
    ("yellow", "--accent-yellow", "rgb(0 0 0 / 80%)"),
    ("orange", "--accent-orange", "white"),
    ("red", "--accent-red", "white"),
    ("pink", "--accent-pink", "white"),
    ("purple", "--accent-purple", "white"),
    ("slate", "--accent-slate", "white"),
];

/// Returns the CSS `:root` rule for the given accent name.
fn accent_rule(accent: &str) -> String {
    let (_, bg, fg) = ACCENTS
        .iter()
        .find(|(name, _, _)| *name == accent)
        .unwrap_or(&("blue", "--accent-blue", "white"));
    format!(":root {{ --accent-bg-color: var({bg}); --accent-fg-color: {fg}; }}")
}

/// Reads the accent color configured in dconf, falling back to blue when the
/// GNOME interface schema is unavailable.
fn read_accent_color() -> String {
    match interface_settings() {
        Some(settings) => settings.string("accent-color").to_string(),
        None => "blue".to_string(),
    }
}

fn interface_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup("org.gnome.desktop.interface", true)?;
    Some(gio::Settings::new("org.gnome.desktop.interface"))
}

/// Keeps following dconf after startup so a changed accent applies live.
fn watch_accent(provider: gtk4::CssProvider) {
    thread_local! {
        // The settings object owns the signal handler, so keep it alive for
        // the lifetime of the main thread.
        static SETTINGS: RefCell<Option<gio::Settings>> = const { RefCell::new(None) };
    }
    SETTINGS.with(|slot| {
        let Some(settings) = interface_settings() else {
            return;
        };
        settings.connect_changed(Some("accent-color"), move |settings, _| {
            let accent = settings.string("accent-color");
            provider.load_from_data(&format!("{CSS}\n{}", accent_rule(&accent)));
        });
        *slot.borrow_mut() = Some(settings);
    });
}

/// Installs the application CSS provider once per process.
pub fn install() {
    if INSTALLED.set(()).is_err() {
        return;
    }
    let provider = gtk4::CssProvider::new();
    let accent = read_accent_color();
    provider.load_from_data(&format!("{CSS}\n{}", accent_rule(&accent)));
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            // USER priority so the app palette wins over themes loaded via
            // GTK_THEME (which GTK applies at user priority).
            gtk4::STYLE_PROVIDER_PRIORITY_USER,
        );
    }
    watch_accent(provider);
}
