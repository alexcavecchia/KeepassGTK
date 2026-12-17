//! Import and export formats.
//!
//! Each module converts between an external file format and
//! [`crate::core::db::EntryInfo`] values. Importers validate their input and
//! return descriptive errors instead of silently dropping data. The TOTP
//! importers and exporters, including the Aegis-compatible JSON format, live in
//! [`totp`].

pub mod csv;
pub mod bitwarden;
pub mod html;
pub mod keepass1;
pub mod onepassword;
pub mod opvault;
pub mod totp;
