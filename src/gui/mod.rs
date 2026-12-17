//! GTK4/LibAdwaita user interface.
//!
//! The main window lives in [`window`], while [`generator`], [`totp`],
//! [`totp_import`] and [`favicon`] are embedded tool pages. Preferences,
//! database settings, the entry editor, the passkey prompt, the tray icon and
//! the GNOME Quick Settings D-Bus interface are separate modules.

pub mod app;
pub mod database_settings;
pub mod entry_editor;
pub mod favicon;
pub mod page;
pub mod window;
pub mod preferences;
pub mod generator;
pub mod passkey_prompt;
pub mod statistics;
pub mod totp;
pub mod totp_import;
pub mod clipboard;
pub mod quick;
pub mod tray;
pub mod style;
