//! Password and passphrase generator page (Tools → Password Generator).
//! Rendered as an embedded page with the shared header from [`super::page`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use rand::Rng;

use crate::core::config;
use crate::core::password_rules::{self, GroupKind};
use crate::gui::{clipboard, window};

const WORDLIST_TEXT: &str = include_str!("../resources/eff_large.wordlist");

const CSS: &str = r#"
.gen-password {
  font-family: monospace;
  font-size: 1.05em;
  /* Room for the three action buttons overlaid on the right end. */
  padding-right: 112px;
}
.gen-char {
  min-height: 30px;
  padding: 6px 2px;
  border-radius: 8px;
}
.gen-char:checked {
  background-color: @accent_bg_color;
  color: @accent_fg_color;
}
.gen-bar > trough {
  min-height: 6px;
  border-radius: 3px;
}
.gen-bar > trough > progress {
  background-color: #2ec27e;
  border-radius: 3px;
}
.gen-bar.gen-good > trough > progress {
  background-color: #e5a50a;
}
.gen-bar.gen-weak > trough > progress {
  background-color: #ff7800;
}
.gen-bar.gen-poor > trough > progress {
  background-color: #e01b24;
}
"#;

struct Wordlist {
    label: String,
    words: Rc<Vec<String>>,
}

struct Ui {
    window: gtk4::Window,
    overlay: adw::ToastOverlay,
    stack: gtk4::Stack,
    password: gtk4::Entry,
    bar: gtk4::ProgressBar,
    quality: gtk4::Label,
    chars: gtk4::Label,
    entropy: gtk4::Label,
    size_scale: gtk4::Scale,
    size_spin: gtk4::SpinButton,
    groups: Vec<(gtk4::ToggleButton, GroupKind)>,
    extra: gtk4::Entry,
    exclude: gtk4::Entry,
    hex: gtk4::ToggleButton,
    similar: gtk4::CheckButton,
    all_groups: gtk4::CheckButton,
    wordlists: RefCell<Vec<Wordlist>>,
    wordlist_dd: gtk4::DropDown,
    word_count_scale: gtk4::Scale,
    word_count_spin: gtk4::SpinButton,
    separator: gtk4::Entry,
    case_dd: gtk4::DropDown,
    guard: Cell<bool>,
}

/// Builds the password generator page that replaces the main view inside the
/// application window. Like the unlock page it has no sidebar; `on_close`
/// returns to the main view.
pub fn build(parent: &impl IsA<gtk4::Window>, on_close: Rc<dyn Fn()>) -> gtk4::Widget {
    let cfg = config::load();
    install_css();
    let parent_window: gtk4::Window = parent.clone().upcast();

    let overlay = adw::ToastOverlay::new();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(4);
    root.set_margin_start(12);
    root.set_margin_end(12);

    // ------------------------------------------------------------------
    // Generated password field + actions
    // ------------------------------------------------------------------
    let password = gtk4::Entry::new();
    password.set_hexpand(true);
    password.set_editable(false);
    password.set_visibility(true);
    password.set_placeholder_text(Some(crate::i18n::tr("Generated password")));
    password.add_css_class("gen-password");

    // The actions live inside the entry: the buttons are overlays on its right
    // end and the entry reserves that space with a right padding (see the
    // `.gen-password` rule), so the password never runs underneath them.
    let regenerate = gtk4::Button::from_icon_name("view-refresh-symbolic");
    regenerate.set_tooltip_text(Some(crate::i18n::tr("Generate a new password")));
    let copy = gtk4::Button::from_icon_name("edit-copy-symbolic");
    copy.set_tooltip_text(Some(crate::i18n::tr("Copy to clipboard")));
    let reveal = gtk4::Button::from_icon_name("view-reveal-symbolic");
    reveal.set_tooltip_text(Some(crate::i18n::tr("Show or hide password")));

    for button in [&regenerate, &copy, &reveal] {
        button.add_css_class("flat");
        button.add_css_class("circular");
        button.set_valign(gtk4::Align::Center);
    }

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    actions.set_halign(gtk4::Align::End);
    actions.set_valign(gtk4::Align::Center);
    actions.set_margin_end(4);
    actions.append(&regenerate);
    actions.append(&copy);
    actions.append(&reveal);

    let password_field = gtk4::Overlay::new();
    password_field.set_hexpand(true);
    password_field.set_child(Some(&password));
    // The overlay must not add its own width to the entry.
    password_field.set_measure_overlay(&actions, false);
    password_field.add_overlay(&actions);

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    top_row.append(&password_field);
    root.append(&top_row);

    // ------------------------------------------------------------------
    // Strength bar + statistics
    // ------------------------------------------------------------------
    let bar = gtk4::ProgressBar::new();
    bar.set_show_text(false);
    bar.set_hexpand(true);
    bar.set_fraction(1.0);
    bar.add_css_class("gen-bar");
    root.append(&bar);

    let stats = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let quality = gtk4::Label::new(None);
    quality.set_xalign(0.0);
    quality.set_hexpand(true);
    quality.add_css_class("caption");
    let chars = gtk4::Label::new(None);
    chars.set_xalign(0.5);
    chars.add_css_class("caption");
    let entropy = gtk4::Label::new(None);
    entropy.set_xalign(1.0);
    entropy.set_hexpand(true);
    entropy.add_css_class("caption");
    stats.append(&quality);
    stats.append(&chars);
    stats.append(&entropy);
    root.append(&stats);

    // ------------------------------------------------------------------
    // Password tab
    // ------------------------------------------------------------------
    let size_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 128.0, 1.0);
    size_scale.set_hexpand(true);
    size_scale.set_draw_value(false);
    let initial_length = cfg.password_length.clamp(1, 128);
    size_scale.set_value(initial_length as f64);

    let size_spin = gtk4::SpinButton::with_range(1.0, 128.0, 1.0);
    size_spin.set_numeric(true);
    size_spin.set_value(initial_length as f64);
    size_spin.set_width_chars(4);

    let size_label = gtk4::Label::new(Some(crate::i18n::tr("Size:")));
    size_label.set_xalign(1.0);
    size_label.set_valign(gtk4::Align::Center);

    let size_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    size_row.append(&size_label);
    size_row.append(&size_scale);
    size_row.append(&size_spin);

    // Rows that stack vertically when the page is narrow.
    let mut reflow: Vec<(gtk4::Box, gtk4::Label)> = Vec::new();

    let type_label = gtk4::Label::new(Some(crate::i18n::tr("Character Type")));
    type_label.set_xalign(0.0);
    type_label.set_margin_top(6);

    // The character groups used to be a fixed 5-column grid; a FlowBox with a
    // maximum of 5 per line wraps into 4 and 3 columns as the page gets
    // narrower, without any breakpoint bookkeeping.
    let char_grid = gtk4::FlowBox::new();
    char_grid.set_selection_mode(gtk4::SelectionMode::None);
    char_grid.set_homogeneous(true);
    char_grid.set_max_children_per_line(5);
    char_grid.set_min_children_per_line(1);
    char_grid.set_column_spacing(6);
    char_grid.set_row_spacing(6);
    char_grid.set_valign(gtk4::Align::Start);

    let mut groups = Vec::new();
    for (label, kind) in password_rules::GROUPS.iter() {
        let button = gtk4::ToggleButton::new();
        let text = gtk4::Label::new(Some(crate::i18n::tr(label)));
        text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        text.set_max_width_chars(10);
        button.set_child(Some(&text));
        button.set_hexpand(true);
        button.add_css_class("gen-char");
        // Same initial selection as the reference screenshots.
        let active = !matches!(label, &"Extended ASCII" | &"\" '");
        button.set_active(active);
        char_grid.append(&button);
        groups.push((button, *kind));
    }

    let extra = gtk4::Entry::new();
    extra.set_hexpand(true);
    let exclude = gtk4::Entry::new();
    exclude.set_hexpand(true);
    let hex = gtk4::ToggleButton::with_label(crate::i18n::tr("Hex"));

    let (extra_row, extra_label) = form_row(crate::i18n::tr("Also choose from:"), &[extra.upcast_ref()]);
    let (exclude_row, exclude_label) =
        form_row(crate::i18n::tr("Do not include:"), &[exclude.upcast_ref(), hex.upcast_ref()]);
    reflow.push((extra_row.clone(), extra_label));
    reflow.push((exclude_row.clone(), exclude_label));

    let adv_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    adv_box.set_margin_top(4);
    adv_box.append(&extra_row);
    adv_box.append(&exclude_row);

    let similar = gtk4::CheckButton::with_label(crate::i18n::tr("Exclude similar characters"));
    similar.set_active(true);
    // The long sentence would force the page wider than the supported minimum,
    // so the label is kept short and the full explanation lives in a tooltip.
    let all_groups = gtk4::CheckButton::with_label(crate::i18n::tr("All groups"));
    all_groups.set_tooltip_text(Some(crate::i18n::tr("Select characters from all groups")));
    all_groups.set_active(true);

    let advanced = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    advanced.set_margin_top(4);
    advanced.append(&adv_box);
    advanced.append(&similar);
    advanced.append(&all_groups);

    let password_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    password_page.set_margin_top(10);
    password_page.set_margin_bottom(10);
    password_page.set_margin_start(10);
    password_page.set_margin_end(10);
    password_page.append(&size_row);
    password_page.append(&type_label);
    password_page.append(&char_grid);
    password_page.append(&advanced);

    // ------------------------------------------------------------------
    // Passphrase tab
    // ------------------------------------------------------------------
    let builtin_words: Vec<String> = WORDLIST_TEXT
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let wordlists = vec![Wordlist {
        label: crate::i18n::tr("(SYSTEM) eff_large.wordlist").to_string(),
        words: Rc::new(builtin_words),
    }];

    let wordlist_dd =
        gtk4::DropDown::from_strings(&[crate::i18n::tr("(SYSTEM) eff_large.wordlist")]);
    wordlist_dd.set_hexpand(true);

    let remove_wl = gtk4::Button::from_icon_name("user-trash-symbolic");
    remove_wl.add_css_class("flat");
    remove_wl.set_tooltip_text(Some(crate::i18n::tr("Remove word list")));
    let add_wl = gtk4::Button::from_icon_name("list-add-symbolic");
    add_wl.add_css_class("flat");
    add_wl.set_tooltip_text(Some(crate::i18n::tr("Add word list")));

    let wordlist_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    wordlist_row.set_hexpand(true);
    wordlist_row.append(&wordlist_dd);
    wordlist_row.append(&remove_wl);
    wordlist_row.append(&add_wl);

    let word_count_scale =
        gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 64.0, 1.0);
    word_count_scale.set_hexpand(true);
    word_count_scale.set_draw_value(false);
    word_count_scale.set_value(7.0);

    let word_count_spin = gtk4::SpinButton::with_range(1.0, 64.0, 1.0);
    word_count_spin.set_numeric(true);
    word_count_spin.set_value(7.0);
    word_count_spin.set_width_chars(4);

    let word_count_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    word_count_row.set_hexpand(true);
    word_count_row.append(&word_count_scale);
    word_count_row.append(&word_count_spin);

    let separator = gtk4::Entry::new();
    separator.set_text(" ");
    separator.set_width_chars(18);
    separator.set_max_width_chars(18);
    separator.set_halign(gtk4::Align::Start);

    let case_dd = gtk4::DropDown::from_strings(&[crate::i18n::tr("lowercase"), crate::i18n::tr("UPPERCASE"), crate::i18n::tr("Title Case")]);
    case_dd.set_selected(2);
    case_dd.set_halign(gtk4::Align::Start);

    let (wordlist_form, wordlist_label) =
        form_row(crate::i18n::tr("Word list:"), &[wordlist_row.upcast_ref()]);
    let (count_form, count_label) =
        form_row(crate::i18n::tr("Number of words:"), &[word_count_row.upcast_ref()]);
    let (separator_form, separator_label) =
        form_row(crate::i18n::tr("Word separator:"), &[separator.upcast_ref()]);
    let (case_form, case_label) = form_row(crate::i18n::tr("Word box:"), &[case_dd.upcast_ref()]);
    reflow.push((wordlist_form.clone(), wordlist_label));
    reflow.push((count_form.clone(), count_label));
    reflow.push((separator_form.clone(), separator_label));
    reflow.push((case_form.clone(), case_label));

    let pp_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    pp_box.set_margin_top(14);
    pp_box.set_margin_start(8);
    pp_box.set_margin_end(8);
    pp_box.set_valign(gtk4::Align::Start);
    pp_box.append(&wordlist_form);
    pp_box.append(&count_form);
    pp_box.append(&separator_form);
    pp_box.append(&case_form);

    let passphrase_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    passphrase_page.set_margin_top(8);
    passphrase_page.append(&pp_box);

    // ------------------------------------------------------------------
    // Tabs
    // ------------------------------------------------------------------
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);
    stack.set_vexpand(true);
    stack.add_titled(&password_page, Some("password"), crate::i18n::tr("Password"));
    stack.add_titled(&passphrase_page, Some("passphrase"), crate::i18n::tr("Word list"));

    let switcher = gtk4::StackSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_halign(gtk4::Align::Start);
    switcher.set_margin_top(2);

    root.append(&switcher);
    root.append(&stack);

    // Same adaptive pattern as the main view: the content lives in an
    // AdwBreakpointBin with an explicit minimum size, and the breakpoints are
    // attached to that bin instead of the window. A single breakpoint reflows
    // every form row from one line into label-above-control, which is what
    // makes the page fit the minimum width without clipping anything.
    //
    // The bin reports no minimum of its own (it has breakpoints), so the
    // content sits in a ScrolledWindow: the vertical scrollbar appears when
    // the reflowed content is taller than the window.
    let content_bin = adw::BreakpointBin::new();
    content_bin.set_width_request(crate::gui::page::PAGE_MIN_WIDTH);
    content_bin.set_height_request(320);

    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 560sp")
            .expect("valid breakpoint condition"),
    );
    for (row, label) in &reflow {
        breakpoint.add_setter(
            row,
            "orientation",
            Some(&gtk4::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(label, "xalign", Some(&0.0f32.to_value()));
    }
    breakpoint.add_setter(
        &stats,
        "orientation",
        Some(&gtk4::Orientation::Vertical.to_value()),
    );
    breakpoint.add_setter(&chars, "xalign", Some(&0.0f32.to_value()));
    breakpoint.add_setter(&entropy, "xalign", Some(&0.0f32.to_value()));
    content_bin.add_breakpoint(breakpoint);

    // The scrolled window and the clamp are the bin's child, not its parent:
    // AdwBreakpointBin allocates its child at the declared minimum size, so
    // the scrolling has to happen inside it. The clamp keeps the form at a
    // readable width on wide windows.
    let clamp = adw::Clamp::builder()
        .maximum_size(700)
        .tightening_threshold(320)
        .child(&root)
        .build();

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .overlay_scrolling(false)
        .child(&clamp)
        .build();

    content_bin.set_child(Some(&scrolled));
    overlay.set_child(Some(&content_bin));

    // Bottom bar with the close button.
    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    bottom.set_margin_top(6);
    bottom.set_margin_bottom(10);
    bottom.set_margin_start(18);
    bottom.set_margin_end(18);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let close = gtk4::Button::with_label(crate::i18n::tr("Close"));
    bottom.append(&spacer);
    bottom.append(&close);

    let view = crate::gui::page::shell(crate::i18n::tr("Password generator"), &overlay, on_close.clone());
    view.add_bottom_bar(&bottom);

    // ------------------------------------------------------------------
    // State + signal wiring
    // ------------------------------------------------------------------
    let ui = Rc::new(Ui {
        window: parent_window.clone(),
        overlay: overlay.clone(),
        stack: stack.clone(),
        password: password.clone(),
        bar: bar.clone(),
        quality: quality.clone(),
        chars: chars.clone(),
        entropy: entropy.clone(),
        size_scale: size_scale.clone(),
        size_spin: size_spin.clone(),
        groups,
        extra: extra.clone(),
        exclude: exclude.clone(),
        hex: hex.clone(),
        similar: similar.clone(),
        all_groups: all_groups.clone(),
        wordlists: RefCell::new(wordlists),
        wordlist_dd: wordlist_dd.clone(),
        word_count_scale: word_count_scale.clone(),
        word_count_spin: word_count_spin.clone(),
        separator: separator.clone(),
        case_dd: case_dd.clone(),
        guard: Cell::new(false),
    });

    {
        let on_close = on_close.clone();
        close.connect_clicked(move |_| on_close());
    }
    {
        let ui = ui.clone();
        regenerate.connect_clicked(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        copy.connect_clicked(move |_| {
            let text = ui.password.text().to_string();
            let cfg = config::load();
            let timeout = if cfg.clear_clipboard {
                cfg.clipboard_timeout
            } else {
                0
            };
            clipboard::copy_text(&text, timeout);
            ui.overlay.add_toast(adw::Toast::new(crate::i18n::tr("Password copied")));
        });
    }
    {
        let revealed = Rc::new(Cell::new(true));
        reveal.connect_clicked(move |button| {
            let show = !revealed.get();
            revealed.set(show);
            password.set_visibility(show);
            button.set_icon_name(if show {
                "view-reveal-symbolic"
            } else {
                "view-conceal-symbolic"
            });
        });
    }

    // Length: keep scale and spin in sync.
    {
        let ui = ui.clone();
        size_scale.connect_value_changed(move |scale| {
            if ui.guard.get() {
                return;
            }
            ui.guard.set(true);
            ui.size_spin.set_value(scale.value().round());
            ui.guard.set(false);
            refresh(&ui);
        });
    }
    {
        let ui = ui.clone();
        size_spin.connect_value_changed(move |spin| {
            if ui.guard.get() {
                return;
            }
            ui.guard.set(true);
            ui.size_scale.set_value(spin.value());
            ui.guard.set(false);
            refresh(&ui);
        });
    }
    for (button, _) in &ui.groups {
        let ui = ui.clone();
        button.connect_toggled(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        extra.connect_changed(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        exclude.connect_changed(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        hex.connect_toggled(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        similar.connect_toggled(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        all_groups.connect_toggled(move |_| refresh(&ui));
    }

    // Passphrase controls.
    {
        let ui = ui.clone();
        word_count_scale.connect_value_changed(move |scale| {
            if ui.guard.get() {
                return;
            }
            ui.guard.set(true);
            ui.word_count_spin.set_value(scale.value().round());
            ui.guard.set(false);
            refresh(&ui);
        });
    }
    {
        let ui = ui.clone();
        word_count_spin.connect_value_changed(move |spin| {
            if ui.guard.get() {
                return;
            }
            ui.guard.set(true);
            ui.word_count_scale.set_value(spin.value());
            ui.guard.set(false);
            refresh(&ui);
        });
    }
    {
        let ui = ui.clone();
        separator.connect_changed(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        case_dd.connect_selected_notify(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        wordlist_dd.connect_selected_notify(move |_| refresh(&ui));
    }
    {
        let ui = ui.clone();
        stack.connect_visible_child_name_notify(move |_| refresh(&ui));
    }

    // Wordlist management.
    {
        let ui = ui.clone();
        remove_wl.connect_clicked(move |_| {
            let index = ui.wordlist_dd.selected() as usize;
            if index == 0 {
                ui.overlay.add_toast(adw::Toast::new(
                    crate::i18n::tr("System word list cannot be removed"),
                ));
                return;
            }
            if index < ui.wordlists.borrow().len() {
                ui.wordlists.borrow_mut().remove(index);
                rebuild_wordlists(&ui);
                refresh(&ui);
            }
        });
    }
    {
        let ui = ui.clone();
        add_wl.connect_clicked(move |_| {
            let window = ui.window.clone();
            let ui = ui.clone();
            window::open_file(
                &window,
                crate::i18n::tr("Select word list"),
                move |path| match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let words: Vec<String> = text
                            .lines()
                            .map(|line| line.trim().to_string())
                            .filter(|line| !line.is_empty() && !line.starts_with('#'))
                            .collect();
                        if words.is_empty() {
                            ui.overlay
                                .add_toast(adw::Toast::new(crate::i18n::tr("The word list is empty")));
                            return;
                        }
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "wordlist".into());
                        ui.wordlists.borrow_mut().push(Wordlist {
                            label: crate::i18n::tr_fmt("(USER) {}", &[name.clone()]),
                            words: Rc::new(words),
                        });
                        let index = ui.wordlists.borrow().len() as u32 - 1;
                        rebuild_wordlists(&ui);
                        ui.wordlist_dd.set_selected(index);
                        refresh(&ui);
                    }
                    Err(e) => {
                        ui.overlay
                            .add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                            "Unable to read: {}",
                            &[e.to_string()],
                        )));
                    }
                },
            );
        });
    }

    refresh(&ui);
    view.upcast()
}

// ---------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------

fn refresh(ui: &Ui) {
    let passphrase_mode = ui.stack.visible_child_name().as_deref() == Some("passphrase");
    let text = if passphrase_mode {
        generate_passphrase(ui)
    } else {
        generate_password(ui)
    };

    ui.password.set_text(&text);
    let char_count = text.chars().count();

    let entropy = if passphrase_mode {
        let index = ui.wordlist_dd.selected() as usize;
        let word_count = ui.word_count_spin.value_as_int() as f64;
        let size = ui
            .wordlists
            .borrow()
            .get(index)
            .map(|w| w.words.len())
            .unwrap_or(0);
        if size > 1 {
            word_count * (size as f64).log2()
        } else {
            0.0
        }
    } else {
        let pool = selected_pool(ui);
        let size = pool.chars().count();
        if size > 1 {
            char_count as f64 * (size as f64).log2()
        } else {
            0.0
        }
    };

    let (label, class) = quality(entropy);
    ui.quality
        .set_text(&crate::i18n::tr_fmt("Quality: {}", &[label.to_string()]));
    ui.chars
        .set_text(&crate::i18n::tr_fmt("Characters: {}", &[char_count.to_string()]));
    // E = log2(R^L): the pool size R contributes log2(R) bits per character.
    ui.entropy.set_text(&crate::i18n::tr_fmt(
        "Entropy: {} bits",
        &[format!("{entropy:.2}")],
    ));
    for old in ["gen-strong", "gen-good", "gen-weak", "gen-poor"] {
        ui.bar.remove_css_class(old);
    }
    ui.bar.add_css_class(class);
    ui.bar.set_fraction((entropy / 128.0).clamp(0.0, 1.0));
}

fn quality(entropy: f64) -> (&'static str, &'static str) {
    if entropy >= 112.0 {
        (crate::i18n::tr("Excellent"), "gen-strong")
    } else if entropy >= 80.0 {
        (crate::i18n::tr("Good"), "gen-good")
    } else if entropy >= 64.0 {
        (crate::i18n::tr("Weak"), "gen-weak")
    } else {
        (crate::i18n::tr("Poor"), "gen-poor")
    }
}

fn excluded_chars(ui: &Ui) -> Vec<char> {
    let mut excluded: Vec<char> = ui.exclude.text().chars().collect();
    if ui.similar.is_active() {
        excluded.extend(['l', 'I', '1', 'o', 'O', '0']);
    }
    excluded
}

fn selected_pool(ui: &Ui) -> String {
    let excluded = excluded_chars(ui);

    let mut raw = String::new();
    if ui.hex.is_active() {
        raw.push_str("0123456789ABCDEF");
    } else {
        for (button, kind) in &ui.groups {
            if button.is_active() {
                raw.extend(password_rules::chars_of(*kind));
            }
        }
        raw.push_str(&ui.extra.text());
    }

    let mut seen = std::collections::HashSet::new();
    raw.chars()
        .filter(|c| !excluded.contains(c) && seen.insert(*c))
        .collect()
}

fn generate_password(ui: &Ui) -> String {
    let length = ui.size_spin.value_as_int().max(1) as usize;
    let pool: Vec<char> = selected_pool(ui).chars().collect();
    if pool.is_empty() {
        return String::new();
    }
    let excluded = excluded_chars(ui);
    let mut rng = rand::thread_rng();

    let mut out: Vec<char> = Vec::with_capacity(length);

    // Guarantee at least one character from each enabled group.
    if ui.all_groups.is_active() && !ui.hex.is_active() {
        for (button, kind) in &ui.groups {
            if !button.is_active() || out.len() >= length {
                continue;
            }
            let candidates: Vec<char> = password_rules::chars_of(*kind)
                .into_iter()
                .filter(|c| !excluded.contains(c))
                .collect();
            if !candidates.is_empty() {
                out.push(candidates[rng.gen_range(0..candidates.len())]);
            }
        }
    }

    while out.len() < length {
        out.push(pool[rng.gen_range(0..pool.len())]);
    }

    // Shuffle so the guaranteed characters are not always at the front.
    for i in (1..out.len()).rev() {
        let j = rng.gen_range(0..=i);
        out.swap(i, j);
    }

    out.into_iter().collect()
}

fn generate_passphrase(ui: &Ui) -> String {
    let index = ui.wordlist_dd.selected() as usize;
    let words = {
        let lists = ui.wordlists.borrow();
        match lists.get(index) {
            Some(list) if !list.words.is_empty() => list.words.clone(),
            _ => return String::new(),
        }
    };
    let count = ui.word_count_spin.value_as_int().max(1) as usize;
    let separator = ui.separator.text().to_string();
    let case = ui.case_dd.selected();
    let mut rng = rand::thread_rng();

    let chosen: Vec<String> = (0..count)
        .map(|_| {
            let word = &words[rng.gen_range(0..words.len())];
            match case {
                0 => word.to_lowercase(),
                1 => word.to_uppercase(),
                _ => title_case(word),
            }
        })
        .collect();

    chosen.join(&separator)
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

fn rebuild_wordlists(ui: &Ui) {
    let labels: Vec<String> = ui
        .wordlists
        .borrow()
        .iter()
        .map(|list| list.label.clone())
        .collect();
    let refs: Vec<&str> = labels.iter().map(|label| label.as_str()).collect();
    let model = gtk4::StringList::new(&refs);
    ui.wordlist_dd.set_model(Some(&model));
    ui.wordlist_dd.set_selected(0);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Label plus controls on a single line, right aligned like the reference
/// dialog. The page breakpoint turns these rows vertical on narrow windows, so
/// the controls keep the full page width instead of squeezing the label.
fn form_row(label: &str, controls: &[&gtk4::Widget]) -> (gtk4::Box, gtk4::Label) {
    let text = gtk4::Label::new(Some(label));
    text.set_xalign(1.0);
    text.set_valign(gtk4::Align::Center);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.append(&text);
    for control in controls {
        row.append(*control);
    }
    (row, text)
}

pub(crate) fn install_css() {
    thread_local! {
        static INSTALLED: Cell<bool> = Cell::new(false);
    }
    INSTALLED.with(|installed| {
        if installed.get() {
            return;
        }
        installed.set(true);
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(CSS);
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}
