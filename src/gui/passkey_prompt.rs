//! Confirmation dialog for passkey registration and sign-in.
//!
//! The browser protocol runs on a background thread. It hands a [`Prompt`] to
//! this module through [`crate::passkeys::take_prompt`] and waits for
//! [`crate::passkeys::answer_prompt`]. Nothing is ever signed or stored
//! without the user pressing "Continue".

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::passkeys::{self, Prompt, PromptKind};

/// Shows the confirmation dialog for a pending WebAuthn request and
/// answers it when the dialog is closed.
pub fn show(parent: &adw::ApplicationWindow, prompt: Prompt) {
    if !parent.is_visible() {
        parent.set_visible(true);
    }
    parent.present();

    let heading = match prompt.kind {
        PromptKind::Register => crate::i18n::tr("Register passkey?"),
        PromptKind::Authenticate => crate::i18n::tr("Sign in with passkey?"),
    };
    let dialog = adw::AlertDialog::builder().heading(heading).build();

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(8);
    content.set_margin_end(8);

    let site = gtk4::Label::new(Some(&format!("{} ({})", prompt.rp_name, prompt.rp_id)));
    site.set_wrap(true);
    site.set_xalign(0.0);
    site.add_css_class("title-4");
    content.append(&site);

    let description = match prompt.kind {
        PromptKind::Register => crate::i18n::tr_fmt(
            "A passkey will be created for the account \"{}\" and stored in the database.",
            &[prompt.username.clone()],
        ),
        PromptKind::Authenticate if prompt.accounts.len() > 1 => {
            crate::i18n::tr("Choose the account you want to sign in with.").to_string()
        }
        PromptKind::Authenticate => crate::i18n::tr_fmt(
            "Sign in to the account \"{}\".",
            &[prompt.username.clone()],
        ),
    };
    let label = gtk4::Label::new(Some(&description));
    label.set_wrap(true);
    label.set_xalign(0.0);
    content.append(&label);

    let mut dropdown: Option<gtk4::DropDown> = None;
    if prompt.kind == PromptKind::Authenticate && prompt.accounts.len() > 1 {
        let labels: Vec<&str> = prompt.accounts.iter().map(String::as_str).collect();
        let selection = gtk4::DropDown::from_strings(&labels);
        selection.set_selected(0);
        selection.set_margin_top(4);
        content.append(&selection);
        dropdown = Some(selection);
    }

    dialog.set_extra_child(Some(&content));
    dialog.add_response("cancel", crate::i18n::tr("Cancel"));
    dialog.add_response("continue", crate::i18n::tr("Continue"));
    dialog.set_default_response(Some("continue"));
    dialog.set_close_response("cancel");

    let answered = Rc::new(Cell::new(false));
    let prompt_id = prompt.id;

    {
        let answered = answered.clone();
        let dialog = dialog.clone();
        let dropdown = dropdown.clone();
        dialog.clone().connect_response(Some("continue"), move |_, _| {
            if !answered.replace(true) {
                let selection = dropdown
                    .as_ref()
                    .map(|widget| widget.selected() as usize)
                    .unwrap_or(0);
                passkeys::answer_prompt(prompt_id, Some(selection));
            }
            dialog.close();
        });
    }
    {
        let answered = answered.clone();
        let dialog = dialog.clone();
        dialog.clone().connect_response(Some("cancel"), move |_, _| {
            if !answered.replace(true) {
                passkeys::answer_prompt(prompt_id, None);
            }
            dialog.close();
        });
    }
    {
        // `AdwAlertDialog` emits `closed` *before* `response` when a button is
        // pressed. Canceling here directly would win the race and turn every
        // confirmation into a cancel, so defer the decision to the next main
        // loop iteration: the response handler above runs first and marks the
        // prompt as answered.
        let answered = answered.clone();
        dialog.connect_closed(move |_| {
            let answered = answered.clone();
            gtk4::glib::idle_add_local_once(move || {
                if !answered.replace(true) {
                    passkeys::answer_prompt(prompt_id, None);
                }
            });
        });
    }
    {
        // Mirror the extension's timeout so a forgotten dialog cannot block
        // the browser tab indefinitely.
        let answered = answered.clone();
        let dialog = dialog.clone();
        let timeout = std::time::Duration::from_millis(prompt.timeout_ms.max(1));
        gtk4::glib::timeout_add_local(timeout, move || {
            if !answered.replace(true) {
                passkeys::answer_prompt(prompt_id, None);
            }
            dialog.close();
            gtk4::glib::ControlFlow::Break
        });
    }

    dialog.present(Some(parent));
}
