//! TOTP windows: the per-entry code dialog, the QR/export dialog, the setup
//! dialog and the Tools → TOTP overview with live codes.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::core::db;
use crate::core::totp::{self, Algorithm, Encoder, TotpConfig};

const CSS: &str = r#"
.totp-code {
  font-family: monospace;
  font-size: 1.3em;
  font-weight: 600;
  letter-spacing: 0.10em;
}
.totp-countdown {
  font-feature-settings: "tnum";
  opacity: 0.7;
  min-width: 28px;
}
.totp-progress {
  min-width: 64px;
}
.totp-progress progress {
  background-image: none;
}
"#;

/// Number of color steps used by the countdown bar. Enough for a smooth
/// transition, few enough that every step is a precomputed CSS class.
const COLOR_LEVELS: u8 = 24;

/// Linear interpolation between two GNOME HIG palette colors.
fn lerp_color(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let mix = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// Color of the countdown bar for the elapsed fraction `t` (0 = just
/// refreshed, 1 = about to expire). Uses the GNOME palette (green 3 → yellow 5
/// → orange 3 → red 3) so the bar goes from green to red as the code ages.
fn palette_color(t: f64) -> String {
    const STOPS: [(f64, (u8, u8, u8)); 4] = [
        (0.0, (0x26, 0xa2, 0x69)),  // green 3
        (0.55, (0xe5, 0xa5, 0x0a)), // yellow 5
        (0.8, (0xe6, 0x61, 0x00)),  // orange 3
        (1.0, (0xc0, 0x1c, 0x28)),  // red 3
    ];
    let t = t.clamp(0.0, 1.0);
    let mut color = STOPS[0].1;
    for pair in STOPS.windows(2) {
        let (start, from) = pair[0];
        let (end, to) = pair[1];
        if t <= end {
            let local = if end > start { (t - start) / (end - start) } else { 0.0 };
            color = lerp_color(from, to, local);
            break;
        }
        color = to;
    }
    format!("#{:02x}{:02x}{:02x}", color.0, color.1, color.2)
}

/// Updates the CSS class that colors a progress bar without touching the
/// theme's own progressbar styling.
fn apply_color_level(progress: &gtk4::ProgressBar, current: &Cell<u8>, elapsed: f64) {
    let level = (elapsed.clamp(0.0, 1.0) * (COLOR_LEVELS - 1) as f64).round() as u8;
    let previous = current.get();
    if previous == level {
        return;
    }
    if previous < COLOR_LEVELS {
        progress.remove_css_class(&format!("totp-level-{previous}"));
    }
    progress.add_css_class(&format!("totp-level-{level}"));
    current.set(level);
}

fn install_css() {
    thread_local! {
        static INSTALLED: Cell<bool> = Cell::new(false);
    }
    INSTALLED.with(|installed| {
        if installed.get() {
            return;
        }
        installed.set(true);
        let mut css = String::from(CSS);
        for level in 0..COLOR_LEVELS {
            let fraction = level as f64 / (COLOR_LEVELS - 1) as f64;
            css.push_str(&format!(
                ".totp-progress.totp-level-{level} progress {{ background-color: {}; }}\n",
                palette_color(fraction),
            ));
        }
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(&css);
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

fn copy_timeout() -> u64 {
    let cfg = crate::core::config::load();
    if cfg.clear_clipboard { cfg.clipboard_timeout } else { 0 }
}

/// Convenience wrapper used by the main window: shows the live code when the
/// entry has a token, otherwise opens the setup dialog.
pub fn show_entry_or_setup(
    parent: &impl IsA<gtk4::Window>,
    entry: &db::EntryInfo,
    refresh: Rc<dyn Fn()>,
) -> bool {
    if db::totp_config_for_uuid(&entry.uuid).is_some() {
        show_entry(parent, &entry.uuid, &entry.title, &entry.username);
        true
    } else {
        show_setup(parent, &entry.uuid, &entry.title, refresh);
        false
    }
}

fn copy(text: &str) {
    crate::gui::clipboard::copy_text(text, copy_timeout());
}

/// Builds the small icon that identifies an entry (custom favicon, chosen
/// symbolic icon, or the KeePassXC icon id).
fn entry_icon(entry: &db::EntryInfo) -> gtk4::Widget {
    if let Some(uuid) = &entry.custom_icon_uuid {
        if let Some(data) = db::custom_icon_data(uuid) {
            return crate::icons::favicon_widget(&data);
        }
    }
    let name = entry
        .icon_name
        .clone()
        .unwrap_or_else(|| crate::icons::entry_icon(entry.icon_id).to_string());
    let image = gtk4::Image::from_icon_name(&name);
    image.set_pixel_size(16);
    image.upcast()
}

fn window_header(title: &str, subtitle: &str) -> (adw::HeaderBar, adw::ToolbarView) {
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new(title, subtitle)));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    (header, toolbar)
}

fn clamp(child: &impl IsA<gtk4::Widget>) -> adw::Clamp {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(520);
    clamp.set_tightening_threshold(420);
    clamp.set_child(Some(child));
    clamp
}

// ---------------------------------------------------------------------------
// QR code rendering
// ---------------------------------------------------------------------------

/// Draws `data` as a QR code in a `GtkDrawingArea`. The module matrix is
/// rendered with cairo so the app does not need an image/QR dependency at
/// runtime.
fn qr_widget(data: &str, size: i32) -> gtk4::Widget {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_hexpand(false);
    area.set_vexpand(false);

    match qrcode::QrCode::new(data.as_bytes()) {
        Ok(code) => {
            let code = Rc::new(code);
            area.set_draw_func(move |_, cr, width, height| {
                cr.set_source_rgb(1.0, 1.0, 1.0);
                let _ = cr.paint();

                let quiet = 4.0;
                let modules = code.width() as f64;
                let total = modules + quiet * 2.0;
                let side = width.min(height) as f64;
                let scale = side / total;
                let offset_x = (width as f64 - side) / 2.0;
                let offset_y = (height as f64 - side) / 2.0;

                cr.set_source_rgb(0.0, 0.0, 0.0);
                let colors = code.to_colors();
                let width_modules = code.width();
                for y in 0..width_modules {
                    for x in 0..width_modules {
                        if colors[y * width_modules + x] == qrcode::Color::Dark {
                            cr.rectangle(
                                offset_x + (x as f64 + quiet) * scale,
                                offset_y + (y as f64 + quiet) * scale,
                                scale,
                                scale,
                            );
                        }
                    }
                }
                let _ = cr.fill();
            });
        }
        Err(_) => {
            let label = gtk4::Label::new(Some(crate::i18n::tr("There was an error creating the QR code.")));
            label.set_wrap(true);
            // The drawing area has no child; show the message through the
            // tooltip so the widget still occupies its slot.
            let text = label.text();
            area.set_tooltip_text(Some(text.as_str()));
        }
    }

    area.upcast()
}

// ---------------------------------------------------------------------------
// Live code dialog (Entries → TOTP → Show TOTP)
// ---------------------------------------------------------------------------

/// Shows the current code for one entry, refreshing every second with a
/// countdown bar, like KeePassXC's TOTP dialog.
pub fn show_entry(parent: &impl IsA<gtk4::Window>, uuid: &str, title: &str, username: &str) {
    install_css();
    let Some(config) = db::totp_config_for_uuid(uuid) else {
        return;
    };
    let uri = config.to_uri(title, username);

    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(crate::i18n::tr("TOTP"))
        .default_width(360)
        .build();
    let (header, toolbar) = window_header(title, &crate::i18n::tr("TOTP"));

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let code_label = gtk4::Label::new(Some(""));
    code_label.add_css_class("totp-code");
    code_label.set_selectable(false);
    code_label.set_xalign(0.5);
    root.append(&code_label);

    let progress = gtk4::ProgressBar::new();
    progress.add_css_class("totp-progress");
    root.append(&progress);

    let countdown = gtk4::Label::new(Some(""));
    countdown.add_css_class("totp-countdown");
    countdown.set_xalign(0.5);
    root.append(&countdown);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::Center);

    let copy_btn = gtk4::Button::with_label(&crate::i18n::tr("Copy"));
    copy_btn.add_css_class("suggested-action");
    let qr_btn = gtk4::Button::with_label(&crate::i18n::tr("Show QR Code"));
    actions.append(&copy_btn);
    actions.append(&qr_btn);

    if config.is_custom() {
        let warning = gtk4::Label::new(Some(&crate::i18n::tr(
            "NOTE: These TOTP settings are custom and may not work with other authenticators.",
        )));
        warning.set_wrap(true);
        warning.set_xalign(0.5);
        warning.add_css_class("dim-label");
        root.append(&warning);
    }

    root.append(&actions);
    toolbar.set_content(Some(&clamp(&root)));
    window.set_content(Some(&toolbar));

    {
        let code_label = code_label.clone();
        copy_btn.connect_clicked(move |_| {
            if !code_label.text().is_empty() {
                copy(&code_label.text());
            }
        });
    }
    {
        let window = window.clone();
        let config = config.clone();
        let title = title.to_string();
        let username = username.to_string();
        qr_btn.connect_clicked(move |_| {
            show_qr(
                &window,
                &title,
                &config.to_uri(&title, &username),
                config.is_custom(),
            );
        });
    }

    let update = {
        let code_label = code_label.clone();
        let progress = progress.clone();
        let countdown = countdown.clone();
        let config = config.clone();
        let level = Rc::new(Cell::new(u8::MAX));
        move || {
            if let Some(code) = config.code() {
                code_label.set_text(&code);
            }
            let elapsed = config.progress();
            progress.set_fraction(elapsed);
            apply_color_level(&progress, &level, elapsed);
            let remaining = config.remaining().to_string();
            countdown.set_text(&crate::i18n::tr_fmt("{}s", &[remaining]));
        }
    };
    update();

    let done = Rc::new(Cell::new(false));
    {
        let done = done.clone();
        window.connect_close_request(move |_| {
            done.set(true);
            gtk4::glib::Propagation::Proceed
        });
    }
    let update = Rc::new(update);
    gtk4::glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        if done.get() {
            return gtk4::glib::ControlFlow::Break;
        }
        update();
        gtk4::glib::ControlFlow::Continue
    });

    let _ = header;
    let _ = uri;
    window.present();
}

// ---------------------------------------------------------------------------
// QR / export dialog (Entries → TOTP → Show QR Code)
// ---------------------------------------------------------------------------

/// Shows a QR code for `uri` in a modal dialog.
pub fn show_qr(parent: &impl IsA<gtk4::Window>, title: &str, uri: &str, custom: bool) {
    install_css();
    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(crate::i18n::tr("Show QR Code"))
        .default_width(380)
        .build();
    let (_header, toolbar) = window_header(&crate::i18n::tr("Show QR Code"), title);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let qr = qr_widget(uri, 280);
    qr.set_halign(gtk4::Align::Center);
    root.append(&qr);

    if custom {
        let warning = gtk4::Label::new(Some(&crate::i18n::tr(
            "NOTE: These TOTP settings are custom and may not work with other authenticators.",
        )));
        warning.set_wrap(true);
        warning.add_css_class("dim-label");
        root.append(&warning);
    }

    let uri_label = gtk4::Label::new(Some(uri));
    uri_label.set_wrap(true);
    uri_label.set_wrap_mode(gtk4::pango::WrapMode::Char);
    uri_label.set_max_width_chars(48);
    uri_label.set_width_chars(1);
    uri_label.set_selectable(true);
    uri_label.set_xalign(0.0);
    uri_label.add_css_class("dim-label");
    root.append(&uri_label);

    let copy_btn = gtk4::Button::with_label(&crate::i18n::tr("Copy"));
    copy_btn.set_halign(gtk4::Align::Center);
    {
        let uri = uri.to_string();
        copy_btn.connect_clicked(move |_| copy(&uri));
    }
    root.append(&copy_btn);

    toolbar.set_content(Some(&clamp(&root)));
    window.set_content(Some(&toolbar));
    window.present();
}

// ---------------------------------------------------------------------------
// Setup dialog (Entries → TOTP → Configure TOTP)
// ---------------------------------------------------------------------------

/// Lets the user add, change or remove the token of an entry.
pub fn show_setup(
    parent: &impl IsA<gtk4::Window>,
    uuid: &str,
    title: &str,
    on_saved: Rc<dyn Fn()>,
) {
    let existing = db::totp_config_for_uuid(uuid);
    let username = db::entry_info_by_uuid(uuid)
        .map(|entry| entry.username)
        .unwrap_or_default();
    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(crate::i18n::tr("Set up TOTP"))
        .default_width(440)
        .default_height(520)
        .build();

    let header = adw::HeaderBar::new();
    let cancel = gtk4::Button::with_label(&crate::i18n::tr("Cancel"));
    let save = gtk4::Button::with_label(&crate::i18n::tr("Save"));
    save.add_css_class("suggested-action");
    header.pack_start(&cancel);
    header.pack_end(&save);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);

    let toast_overlay = adw::ToastOverlay::new();
    let page = adw::PreferencesPage::new();

    let token_group = adw::PreferencesGroup::new();
    token_group.set_title(&crate::i18n::tr("TOTP"));

    let secret_row = adw::EntryRow::new();
    secret_row.set_title(&crate::i18n::tr("Secret key"));
    if let Some(config) = &existing {
        secret_row.set_text(&config.secret);
    }
    token_group.add(&secret_row);

    let type_model = gtk4::StringList::new(&[
        &crate::i18n::tr("Time-based (TOTP)"),
        &crate::i18n::tr("Steam"),
        &crate::i18n::tr("Custom"),
    ]);
    let type_row = adw::ComboRow::new();
    type_row.set_title(&crate::i18n::tr("Type"));
    type_row.set_model(Some(&type_model));
    token_group.add(&type_row);

    page.add(&token_group);

    let custom_group = adw::PreferencesGroup::new();
    custom_group.set_title(&crate::i18n::tr("Custom settings"));

    let algorithm_model = gtk4::StringList::new(&["SHA-1", "SHA-256", "SHA-512"]);
    let algorithm_row = adw::ComboRow::new();
    algorithm_row.set_title(&crate::i18n::tr("Algorithm"));
    algorithm_row.set_model(Some(&algorithm_model));
    custom_group.add(&algorithm_row);

    let digits_adjustment = gtk4::Adjustment::new(6.0, 1.0, 10.0, 1.0, 1.0, 0.0);
    let digits_row = adw::SpinRow::new(Some(&digits_adjustment), 1.0, 0);
    digits_row.set_title(&crate::i18n::tr("Digits"));
    custom_group.add(&digits_row);

    let period_adjustment = gtk4::Adjustment::new(30.0, 1.0, 86400.0, 1.0, 10.0, 0.0);
    let period_row = adw::SpinRow::new(Some(&period_adjustment), 1.0, 0);
    period_row.set_title(&crate::i18n::tr("Period (seconds)"));
    custom_group.add(&period_row);

    page.add(&custom_group);

    if let Some(config) = &existing {
        digits_row.set_value(config.digits as f64);
        period_row.set_value(config.period as f64);
        algorithm_row.set_selected(match config.algorithm {
            Algorithm::Sha1 => 0,
            Algorithm::Sha256 => 1,
            Algorithm::Sha512 => 2,
        });
        let selected = match (config.encoder, config.is_custom()) {
            (Encoder::Steam, _) => 1,
            (_, true) => 2,
            _ => 0,
        };
        type_row.set_selected(selected);
    } else {
        type_row.set_selected(0);
    }

    let sync_custom = {
        let custom_group = custom_group.clone();
        let type_row = type_row.clone();
        move || {
            let custom = type_row.selected() == 2;
            custom_group.set_sensitive(custom);
            custom_group.set_visible(custom);
        }
    };
    sync_custom();
    {
        let sync_custom = sync_custom.clone();
        type_row.connect_selected_notify(move |_| sync_custom());
    }

    if existing.is_some() {
        let remove_group = adw::PreferencesGroup::new();
        let remove = gtk4::Button::with_label(&crate::i18n::tr("Remove TOTP"));
        remove.add_css_class("destructive-action");
        remove.set_margin_top(12);
        remove_group.add(&remove);
        page.add(&remove_group);

        let window_for_remove = window.clone();
        let toast_overlay_for_remove = toast_overlay.clone();
        let on_saved = on_saved.clone();
        let uuid = uuid.to_string();
        remove.connect_clicked(move |_| {
            match db::set_entry_otp(&uuid, "") {
                Ok(()) => {
                    let _ = db::save();
                    on_saved();
                    window_for_remove.close();
                }
                Err(error) => {
                    toast_overlay_for_remove.add_toast(adw::Toast::new(&error));
                }
            }
        });
    }

    toast_overlay.set_child(Some(&page));
    toolbar.set_content(Some(&toast_overlay));
    window.set_content(Some(&toolbar));

    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    {
        let window = window.clone();
        let toast_overlay = toast_overlay.clone();
        let type_row = type_row.clone();
        let algorithm_row = algorithm_row.clone();
        let digits_row = digits_row.clone();
        let period_row = period_row.clone();
        let secret_row = secret_row.clone();
        let on_saved = on_saved.clone();
        let uuid = uuid.to_string();
        let title = title.to_string();
        let username = username.clone();
        save.connect_clicked(move |_| {
            let Some(secret) = totp::normalize_secret(&secret_row.text()) else {
                toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr(
                    "You have entered an invalid secret key. The key must be in Base32 format.",
                )));
                return;
            };

            let mut config = TotpConfig::new(&secret).expect("normalized secret");
            match type_row.selected() {
                1 => {
                    config.encoder = Encoder::Steam;
                    config.digits = totp::STEAM_DIGITS;
                }
                2 => {
                    config.digits = digits_row.value() as u32;
                    config.period = period_row.value() as u64;
                    config.algorithm = match algorithm_row.selected() {
                        1 => Algorithm::Sha256,
                        2 => Algorithm::Sha512,
                        _ => Algorithm::Sha1,
                    };
                }
                _ => {}
            }
            if config.digits == 0 || config.digits > 10 || config.period == 0 {
                toast_overlay.add_toast(adw::Toast::new(&crate::i18n::tr(
                    "Invalid TOTP settings.",
                )));
                return;
            }

            let attribute = config.to_attribute(&title, &username);
            match db::set_entry_otp(&uuid, &attribute) {
                Ok(()) => {
                    let _ = db::save();
                    on_saved();
                    window.close();
                }
                Err(error) => {
                    toast_overlay.add_toast(adw::Toast::new(&error));
                }
            }
        });
    }

    window.present();
}

// ---------------------------------------------------------------------------
// Export (Tools → Export → TOTP …)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum ExportFormat {
    AegisJson,
    AegisHtml,
    PlainText,
    GoogleAuthenticator,
}

/// Writes every token in the database to a file chosen by the user.
pub fn export(parent: &impl IsA<gtk4::Window>, format: ExportFormat) {
    let tokens: Vec<crate::format::totp::ImportedTotp> = db::totp_entries()
        .into_iter()
        .filter_map(|entry| {
            let config = db::totp_config_for_uuid(&entry.uuid)?;
            Some(crate::format::totp::ImportedTotp {
                issuer: entry.title,
                account: entry.username,
                note: entry.notes,
                favorite: entry.favorite,
                group: entry.group,
                config,
            })
        })
        .collect();

    let parent_window: gtk4::Window = parent.clone().upcast();

    if tokens.is_empty() {
        let dialog = adw::AlertDialog::builder()
            .heading(crate::i18n::tr("Export TOTP"))
            .body(crate::i18n::tr("This database does not contain any TOTP tokens."))
            .build();
        dialog.add_response("ok", crate::i18n::tr("OK"));
        dialog.set_close_response("ok");
        dialog.present(Some(&parent_window));
        return;
    }

    let (name, contents) = match format {
        ExportFormat::AegisJson => (
            "aegis-totp.json".to_string(),
            crate::format::totp::export_aegis_json(&tokens),
        ),
        ExportFormat::AegisHtml => (
            "aegis-totp.html".to_string(),
            crate::format::totp::export_aegis_html(&tokens),
        ),
        ExportFormat::PlainText => (
            "totp-tokens.txt".to_string(),
            crate::format::totp::export_uri_list(&tokens),
        ),
        ExportFormat::GoogleAuthenticator => (
            "google-authenticator.txt".to_string(),
            crate::format::totp::export_google_migration(&tokens),
        ),
    };

    let title = crate::i18n::tr("Export TOTP");
    let format_for_write = format;
    crate::gui::window::choose_file(
        parent,
        title,
        gtk4::FileChooserAction::Save,
        crate::i18n::tr("Export"),
        Some(&name),
        move |path| {
            if let Err(error) = std::fs::write(&path, &contents) {
                let dialog = adw::AlertDialog::builder()
                    .heading(title)
                    .body(error.to_string())
                    .build();
                dialog.add_response("ok", crate::i18n::tr("OK"));
                dialog.set_close_response("ok");
                dialog.present(Some(&parent_window));
                return;
            }

            if matches!(format_for_write, ExportFormat::GoogleAuthenticator) {
                show_qr(&parent_window, title, &contents, false);
            } else {
                let dialog = adw::AlertDialog::builder()
                    .heading(crate::i18n::tr("TOTP exported"))
                    .body(crate::i18n::tr_fmt(
                        "Exported {} tokens.",
                        &[tokens.len().to_string()],
                    ))
                    .build();
                dialog.add_response("ok", crate::i18n::tr("OK"));
                dialog.set_close_response("ok");
                dialog.present(Some(&parent_window));
            }
        },
    );
}

// ---------------------------------------------------------------------------
// All-tokens window (Tools → TOTP)
// ---------------------------------------------------------------------------

struct RowWidgets {
    config: TotpConfig,
    code: gtk4::Label,
    countdown: gtk4::Label,
    progress: gtk4::ProgressBar,
    color_level: Cell<u8>,
}

/// Header actions of the overview page: import tokens and export the whole
/// database in the formats Aegis (and KeePassGTK) can read.
fn import_export_actions() -> gtk4::Widget {
    let boxed = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let import = gtk4::Button::from_icon_name("stock_shared-to-me-symbolic");
    import.set_tooltip_text(Some(&crate::i18n::tr("Import TOTP")));
    import.set_action_name(Some("win.import_totp"));
    boxed.append(&import);

    let menu = gtk4::gio::Menu::new();
    let export = gtk4::gio::Menu::new();
    export.append(
        Some(&crate::i18n::tr("Aegis JSON")),
        Some("win.export_totp_json"),
    );
    export.append(
        Some(&crate::i18n::tr("Aegis HTML")),
        Some("win.export_totp_html"),
    );
    export.append(
        Some(&crate::i18n::tr("Plain text (otpauth URIs)")),
        Some("win.export_totp_text"),
    );
    export.append(
        Some(&crate::i18n::tr("Google Authenticator QR")),
        Some("win.export_totp_google"),
    );
    menu.append_submenu(Some(&crate::i18n::tr("Export TOTP")), &export);

    let export_btn = gtk4::MenuButton::new();
    export_btn.set_icon_name("stock_shared-by-me-symbolic");
    export_btn.set_tooltip_text(Some(&crate::i18n::tr("Export TOTP")));
    export_btn.set_menu_model(Some(&menu));
    boxed.append(&export_btn);

    boxed.upcast()
}

/// Lists every token in the database with its live code. Like the password
/// generator this is an embedded page that replaces the main view; `on_close`
/// returns to it.
pub fn build(parent: &impl IsA<gtk4::Window>, on_close: Rc<dyn Fn()>) -> gtk4::Widget {
    install_css();
    let entries = db::totp_entries();
    let parent_window: gtk4::Window = parent.clone().upcast();

    if entries.is_empty() {
        let status = adw::StatusPage::new();
        status.set_icon_name(Some("channel-secure-symbolic"));
        status.set_title(&crate::i18n::tr("No TOTP tokens"));
        status.set_description(Some(&crate::i18n::tr(
            "Set up a TOTP token in the entry editor to see it here.",
        )));
        return crate::gui::page::shell_with_actions(
            &crate::i18n::tr("TOTP"),
            &status,
            on_close,
            Some(&import_export_actions()),
        )
        .upcast();
    }

    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    group.set_title(&crate::i18n::tr("TOTP"));
    group.set_description(Some(&crate::i18n::tr("Codes refresh automatically while this window is open.")));

    let mut rows: Vec<RowWidgets> = Vec::new();
    // Suffix widgets that reflow below the 560sp breakpoint: (suffix, info, code).
    let mut reflow: Vec<(gtk4::Box, gtk4::Box, gtk4::Label)> = Vec::new();
    for entry in &entries {
        let Some(config) = db::totp_config_for_uuid(&entry.uuid) else {
            continue;
        };

        let row = adw::ActionRow::new();
        row.set_title(&entry.title);
        row.set_subtitle(if entry.username.is_empty() {
            &crate::i18n::tr("No username")
        } else {
            &entry.username
        });
        row.set_activatable(false);
        row.add_prefix(&entry_icon(entry));

        let suffix = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        suffix.set_valign(gtk4::Align::Center);

        // Code, countdown bar and remaining seconds share one group; on narrow
        // windows the group stacks vertically and the action buttons go below
        // it, so the row title keeps its space instead of being squeezed.
        let info = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        info.set_valign(gtk4::Align::Center);

        let code = gtk4::Label::new(Some(""));
        code.add_css_class("totp-code");
        code.set_selectable(true);
        info.append(&code);

        let meter = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        meter.set_valign(gtk4::Align::Center);

        let progress = gtk4::ProgressBar::new();
        progress.add_css_class("totp-progress");
        progress.set_valign(gtk4::Align::Center);
        meter.append(&progress);

        let countdown = gtk4::Label::new(Some(""));
        countdown.add_css_class("totp-countdown");
        meter.append(&countdown);
        info.append(&meter);
        suffix.append(&info);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        actions.set_valign(gtk4::Align::Center);
        actions.set_halign(gtk4::Align::End);

        let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_btn.add_css_class("flat");
        copy_btn.set_tooltip_text(Some(&crate::i18n::tr("Copy TOTP")));
        {
            let code = code.clone();
            copy_btn.connect_clicked(move |_| {
                if !code.text().is_empty() {
                    copy(&code.text());
                }
            });
        }
        actions.append(&copy_btn);

        let qr_btn = gtk4::Button::from_icon_name("qrcode-symbolic");
        qr_btn.add_css_class("flat");
        qr_btn.set_tooltip_text(Some(&crate::i18n::tr("Show QR Code")));
        {
            let window = parent_window.clone();
            let title = entry.title.clone();
            let username = entry.username.clone();
            let config = config.clone();
            qr_btn.connect_clicked(move |_| {
                show_qr(
                    &window,
                    &title,
                    &config.to_uri(&title, &username),
                    config.is_custom(),
                );
            });
        }
        actions.append(&qr_btn);
        suffix.append(&actions);

        row.add_suffix(&suffix);
        group.add(&row);

        reflow.push((suffix, info, code.clone()));
        rows.push(RowWidgets { config, code, countdown, progress, color_level: Cell::new(u8::MAX) });
    }
    page.add(&group);

    // Adaptive layout following the same pattern as the password generator:
    // the content lives in an AdwBreakpointBin with an explicit minimum size
    // and a breakpoint reflows every row suffix so the page fits the minimum
    // window width without clipping or overlapping widgets. The scrolling
    // happens inside the bin; the clamp keeps the list readable on wide
    // windows.
    let content_bin = adw::BreakpointBin::new();
    content_bin.set_width_request(crate::gui::page::PAGE_MIN_WIDTH);
    content_bin.set_height_request(320);
    content_bin.set_hexpand(true);
    content_bin.set_vexpand(true);

    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 560sp")
            .expect("valid breakpoint condition"),
    );
    for (suffix, info, code) in &reflow {
        breakpoint.add_setter(
            suffix,
            "orientation",
            Some(&gtk4::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(
            info,
            "orientation",
            Some(&gtk4::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(code, "xalign", Some(&0.0f32.to_value()));
    }
    content_bin.add_breakpoint(breakpoint);

    let clamp = adw::Clamp::builder()
        .maximum_size(700)
        .tightening_threshold(320)
        .child(&page)
        .build();
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .overlay_scrolling(false)
        .child(&clamp)
        .build();
    content_bin.set_child(Some(&scrolled));

    let update = {
        let rows = rows;
        move || {
            for row in &rows {
                if let Some(code) = row.config.code() {
                    row.code.set_text(&code);
                }
                let elapsed = row.config.progress();
                row.progress.set_fraction(elapsed);
                apply_color_level(&row.progress, &row.color_level, elapsed);
                let remaining = row.config.remaining().to_string();
                row.countdown.set_text(&crate::i18n::tr_fmt("{}s", &[remaining]));
            }
        }
    };
    update();

    let view = crate::gui::page::shell_with_actions(
        &crate::i18n::tr("TOTP"),
        &content_bin,
        on_close,
        Some(&import_export_actions()),
    );
    let weak_view = view.downgrade();
    gtk4::glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        // Closing the page removes it from the view stack, which ends the
        // refresh loop.
        if weak_view.upgrade().map_or(true, |view| view.parent().is_none()) {
            return gtk4::glib::ControlFlow::Break;
        }
        update();
        gtk4::glib::ControlFlow::Continue
    });

    view.upcast()
}
