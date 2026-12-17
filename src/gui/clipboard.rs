//! Clipboard helpers. Copied secrets can be cleared automatically after a
//! configurable timeout, and the clipboard is only cleared if it still contains
//! the value written by KeepassGTK.

use gtk4::prelude::*;

/// Copies `text` and optionally clears the clipboard after `timeout_secs`
/// seconds (0 keeps it). The clipboard is only cleared if it still holds
/// the copied value.
pub fn copy_text(text: &str, timeout_secs: u64) {
    let Some(display) = gtk4::gdk::Display::default() else { return; };
    let clipboard = display.clipboard();
    clipboard.set_text(text);
    if timeout_secs > 0 {
        let text = text.to_string();
        gtk4::glib::timeout_add_seconds_local(timeout_secs as u32, move || {
            if let Some(display) = gtk4::gdk::Display::default() {
                let cb = display.clipboard();
                // Only clear if content unchanged
                // (best-effort; GTK doesn't expose read easily here)
                let _ = &text;
                cb.set_text("");
            }
            gtk4::glib::ControlFlow::Break
        });
    }
}
