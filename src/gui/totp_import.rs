//! Import dialog that lets the user decide where each imported TOTP token
//! belongs.
//!
//! Tokens read from an Aegis (or other authenticator app) backup do not carry
//! a KeePass reference, so the dialog suggests existing entries by similarity
//! of the issuer/account with the entry title, username and URL. Every token
//! can also be stored in a brand-new entry, skipped, or moved to any other
//! entry the user picks manually. Nothing is written until the user confirms.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::core::db;
use crate::format::totp::ImportedTotp;

/// What happens with one imported token.
#[derive(Clone, Copy)]
enum Choice {
    /// Store the token in the entry at this index of the entry snapshot.
    Entry(usize),
    /// Create a dedicated entry for the token.
    New,
    /// Leave the token out of this import.
    Skip,
}

struct RowState {
    dropdown: gtk4::DropDown,
    model: gtk4::StringList,
    choices: RefCell<Vec<Choice>>,
}

impl RowState {
    fn selected_choice(&self) -> Choice {
        let index = self.dropdown.selected() as usize;
        self.choices
            .borrow()
            .get(index)
            .copied()
            .unwrap_or(Choice::Skip)
    }

    /// Adds an entry that was not in the suggestion list and selects it.
    fn add_entry(&self, entries: &[db::EntryInfo], index: usize) {
        if let Some(position) = self
            .choices
            .borrow()
            .iter()
            .position(|choice| matches!(choice, Choice::Entry(i) if *i == index))
        {
            self.dropdown.set_selected(position as u32);
            return;
        }
        let label = entry_label(&entries[index], None);
        // Keep "Create new entry" and "Do not import" at the end of the list.
        let insert_at = self.choices.borrow().len().saturating_sub(2);
        self.model.splice(insert_at as u32, 0, &[label.as_str()]);
        self.choices.borrow_mut().insert(insert_at, Choice::Entry(index));
        self.dropdown.set_selected(insert_at as u32);
    }
}

/// Shows the association dialog. `fallback_group` receives tokens that the
/// user chooses to store in a new entry when the backup has no group.
pub fn show(
    parent: &impl IsA<gtk4::Window>,
    tokens: Vec<ImportedTotp>,
    fallback_group: String,
    refresh: Rc<dyn Fn()>,
    toast: adw::ToastOverlay,
) {
    if tokens.is_empty() {
        return;
    }

    let entries = Rc::new(db::all_entries());

    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(crate::i18n::tr("Import TOTP"))
        .default_width(860)
        .default_height(640)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let cancel = gtk4::Button::with_label(&crate::i18n::tr("Cancel"));
    header.pack_start(&cancel);
    let import = gtk4::Button::with_label(&crate::i18n::tr("Import"));
    import.add_css_class("suggested-action");
    header.pack_end(&import);
    header.set_title_widget(Some(&adw::WindowTitle::new(
        &crate::i18n::tr("Import TOTP"),
        "",
    )));
    toolbar.add_top_bar(&header);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);

    let hint = gtk4::Label::new(Some(&crate::i18n::tr(
        "Choose which entry should receive each token. The suggestions are based on the issuer, account name and URL of the entries."
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dim-label");
    content.append(&hint);

    // Shown only while the tokens are being written, so the window explains
    // why the import takes a moment on large backups.
    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    progress.set_visible(false);
    progress.set_margin_bottom(4);
    content.append(&progress);

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.add_css_class("boxed-list");

    let mut rows: Vec<Rc<RowState>> = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let suggestions = suggest(&entries, token);

        let row = adw::ActionRow::new();
        row.set_title(&token.title());
        let mut subtitle = token.account.clone();
        if !token.group.trim().is_empty() {
            if !subtitle.is_empty() {
                subtitle.push_str(" · ");
            }
            subtitle.push_str(token.group.trim());
        }
        if subtitle.is_empty() {
            row.set_subtitle(&crate::i18n::tr("Imported token"));
        } else {
            row.set_subtitle(&subtitle);
        }
        row.set_activatable(false);

        let icon = gtk4::Image::from_icon_name("channel-secure-symbolic");
        icon.set_pixel_size(24);
        row.add_prefix(&icon);

        let mut labels: Vec<String> = Vec::new();
        let mut choices: Vec<Choice> = Vec::new();
        for (index, score) in &suggestions {
            labels.push(entry_label(&entries[*index], Some(*score)));
            choices.push(Choice::Entry(*index));
        }
        labels.push(crate::i18n::tr("Create a new entry").to_string());
        choices.push(Choice::New);
        labels.push(crate::i18n::tr("Do not import").to_string());
        choices.push(Choice::Skip);

        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let model = gtk4::StringList::new(&label_refs);
        let dropdown = gtk4::DropDown::new(Some(model.clone()), gtk4::Expression::NONE);
        dropdown.set_valign(gtk4::Align::Center);
        dropdown.set_enable_search(true);

        let default_index = suggestions
            .first()
            .filter(|(_, score)| *score >= 0.5)
            .map(|_| 0u32)
            .unwrap_or((suggestions.len()) as u32);
        dropdown.set_selected(default_index);

        let choose = gtk4::Button::from_icon_name("system-search-symbolic");
        choose.add_css_class("flat");
        choose.set_tooltip_text(Some(&crate::i18n::tr("Choose another entry")));

        let state = Rc::new(RowState {
            dropdown: dropdown.clone(),
            model,
            choices: RefCell::new(choices),
        });
        {
            let state = state.clone();
            let entries = entries.clone();
            let window = window.clone();
            choose.connect_clicked(move |_| {
                let state = state.clone();
                let all = entries.clone();
                let list = all.clone();
                choose_entry(&window, &all, move |index| {
                    state.add_entry(&list, index);
                });
            });
        }

        let suffix = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        suffix.set_valign(gtk4::Align::Center);
        suffix.append(&dropdown);
        suffix.append(&choose);
        row.add_suffix(&suffix);

        list.append(&row);
        rows.push(state);
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();
    content.append(&scrolled);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));

    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    {
        let window = window.clone();
        let entries = entries.clone();
        let refresh = refresh.clone();
        let toast = toast.clone();
        let progress = progress.clone();
        let cancel = cancel.clone();
        let list = list.clone();
        import.connect_clicked(move |import| {
            // Snapshot the decisions before yielding to the main loop: the
            // user cannot change them once the progress bar is visible.
            let plan: Vec<(ImportedTotp, Choice)> = tokens
                .iter()
                .cloned()
                .zip(rows.iter().map(|row| row.selected_choice()))
                .collect();
            let total = plan.len().max(1);
            import.set_sensitive(false);
            cancel.set_sensitive(false);
            list.set_sensitive(false);
            progress.set_fraction(0.0);
            progress.set_visible(true);

            let entries = entries.clone();
            let refresh = refresh.clone();
            let toast = toast.clone();
            let window = window.clone();
            let progress = progress.clone();
            let fallback_group = fallback_group.clone();
            let plan = Rc::new(plan);
            let index = Rc::new(Cell::new(0usize));
            let imported = Rc::new(Cell::new(0usize));

            // One token per idle turn: the progress bar repaints between
            // tokens instead of freezing the whole window on big imports.
            gtk4::glib::idle_add_local(move || {
                let i = index.get();
                if i >= plan.len() {
                    let _ = db::save();
                    refresh();
                    toast.add_toast(adw::Toast::new(&crate::i18n::tr_fmt(
                        "Imported {} tokens",
                        &[imported.get().to_string()],
                    )));
                    window.close();
                    return gtk4::glib::ControlFlow::Break;
                }

                let (token, choice) = &plan[i];
                match *choice {
                    Choice::Skip => {}
                    Choice::Entry(entry_index) => {
                        if let Some(entry) = entries.get(entry_index) {
                            if db::set_entry_otp_in_memory(&entry.uuid, &token.uri()).is_ok() {
                                imported.set(imported.get() + 1);
                            }
                        }
                    }
                    Choice::New => {
                        let group = if !token.group.trim().is_empty() {
                            token.group.trim().to_string()
                        } else if !fallback_group.trim().is_empty() {
                            fallback_group.clone()
                        } else {
                            crate::i18n::tr("TOTP").to_string()
                        };
                        if db::ensure_group_path(&group).is_ok() {
                            let info = db::EntryInfo {
                                group: group.clone(),
                                title: token.title(),
                                username: token.account.clone(),
                                password: String::new(),
                                url: String::new(),
                                notes: token.note.clone(),
                                otp: token.uri(),
                                autotype_sequence: None,
                                expires: false,
                                favorite: token.favorite,
                                passkey: false,
                                has_attachment: false,
                                icon_id: None,
                                icon_name: None,
                                custom_icon_uuid: None,
                                uuid: String::new(),
                            };
                            if db::add_entry(info, &group).is_ok() {
                                imported.set(imported.get() + 1);
                            }
                        }
                    }
                }

                index.set(i + 1);
                progress.set_fraction((i + 1) as f64 / total as f64);
                gtk4::glib::ControlFlow::Continue
            });
        });
    }

    window.present();
}

/// Label used in the dropdown for one entry.
fn entry_label(entry: &db::EntryInfo, score: Option<f64>) -> String {
    let mut label = entry.title.clone();
    if !entry.username.trim().is_empty() {
        label.push_str(" — ");
        label.push_str(entry.username.trim());
    }
    if !entry.otp.trim().is_empty() {
        label.push_str(&format!(" ({})", crate::i18n::tr("has TOTP")));
    }
    if let Some(score) = score {
        label.push_str(&format!(" · {:.0}%", score * 100.0));
    }
    label
}

/// Scores every entry against the token and returns the best matches, highest
/// first. The secret is compared too: an entry that already stores the very
/// same token is always the best suggestion.
fn suggest(entries: &[db::EntryInfo], token: &ImportedTotp) -> Vec<(usize, f64)> {
    let mut scored: Vec<(usize, f64)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (index, score_entry(entry, token)))
        .filter(|(_, score)| *score >= 0.3)
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(8);
    scored
}

fn score_entry(entry: &db::EntryInfo, token: &ImportedTotp) -> f64 {
    if let Some(config) = db::totp_config_for_uuid(&entry.uuid) {
        if config.secret.eq_ignore_ascii_case(token.config.secret.trim()) {
            return 1.0;
        }
    }

    let issuer = fold(&token.issuer);
    let account = fold(&token.account);
    let title = fold(&entry.title);
    let host = url_host(&entry.url);

    let by_issuer = text_similarity(&issuer, &title).max(text_similarity(&issuer, &host));
    let by_user = text_similarity(&account, &fold(&entry.username));

    let mut score: f64 = 0.0;
    score = score.max(0.55 * by_issuer + 0.30 * by_user + 0.15 * text_similarity(&issuer, &host));
    score = score.max(by_issuer);
    score = score.max(0.8 * by_user + 0.2 * by_issuer);

    // The username alone is weak evidence ("dave" exists on many sites), so a
    // match that does not involve the issuer never auto-selects an entry.
    if by_issuer <= 0.0 {
        score = score.min(0.45);
    }
    if account.is_empty() && by_issuer <= 0.0 {
        return 0.0;
    }
    score.min(0.99)
}

/// Lowercase ASCII form used for comparisons.
fn fold(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_space = true;
    for ch in value.chars() {
        let ch = match ch {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        };
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn url_host(url: &str) -> String {
    let url = url.trim();
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    fold(host.trim_start_matches("www."))
}

/// 0..1 similarity: exact match, containment, or shared words.
fn text_similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    if a.contains(b) || b.contains(a) {
        let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        return 0.7 + 0.25 * (short.len() as f64 / long.len() as f64);
    }
    let a_words: Vec<&str> = a.split_whitespace().collect();
    let b_words: Vec<&str> = b.split_whitespace().collect();
    if a_words.is_empty() || b_words.is_empty() {
        return 0.0;
    }
    let common = a_words
        .iter()
        .filter(|word| word.len() > 2 && b_words.contains(word))
        .count();
    if common == 0 {
        return 0.0;
    }
    common as f64 / a_words.len().max(b_words.len()) as f64 * 0.8
}

/// Small searchable list used to move a token to an entry that was not
/// suggested.
fn choose_entry(
    parent: &impl IsA<gtk4::Window>,
    entries: &Rc<Vec<db::EntryInfo>>,
    on_pick: impl Fn(usize) + 'static,
) {
    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(crate::i18n::tr("Choose Entry"))
        .default_width(520)
        .default_height(560)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let cancel = gtk4::Button::with_label(&crate::i18n::tr("Cancel"));
    header.pack_start(&cancel);
    header.set_title_widget(Some(&adw::WindowTitle::new(
        &crate::i18n::tr("Choose Entry"),
        "",
    )));
    toolbar.add_top_bar(&header);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(8);
    content.set_margin_end(8);

    let search = gtk4::SearchEntry::new();
    search.set_placeholder_text(Some(&crate::i18n::tr("Search entries")));
    content.append(&search);

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.set_activate_on_single_click(true);
    list.add_css_class("boxed-list");

    let mut rows: Vec<(gtk4::ListBoxRow, String)> = Vec::new();
    for entry in entries.iter() {
        let row = adw::ActionRow::new();
        row.set_title(&entry.title);
        let mut subtitle = entry.username.clone();
        if !entry.group.trim().is_empty() {
            if !subtitle.is_empty() {
                subtitle.push_str(" · ");
            }
            subtitle.push_str(entry.group.trim());
        }
        if !entry.url.trim().is_empty() {
            if !subtitle.is_empty() {
                subtitle.push_str(" · ");
            }
            subtitle.push_str(entry.url.trim());
        }
        row.set_subtitle(&subtitle);
        row.set_activatable(true);
        let boxed = gtk4::ListBoxRow::new();
        boxed.set_child(Some(&row));
        boxed.set_activatable(true);
        list.append(&boxed);
        rows.push((
            boxed,
            format!(
                "{} {} {}",
                entry.title.to_ascii_lowercase(),
                entry.username.to_ascii_lowercase(),
                entry.url.to_ascii_lowercase()
            ),
        ));
    }

    {
        let rows = rows.clone();
        search.connect_search_changed(move |search| {
            let needle = search.text().to_string().to_ascii_lowercase();
            for (row, haystack) in &rows {
                row.set_visible(needle.is_empty() || haystack.contains(&needle));
            }
        });
    }

    {
        let window = window.clone();
        let on_pick = Rc::new(on_pick);
        list.connect_row_activated(move |_, row| {
            let index = row.index();
            if index >= 0 {
                on_pick(index as usize);
            }
            window.close();
        });
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();
    content.append(&scrolled);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));

    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }

    window.present();
}
