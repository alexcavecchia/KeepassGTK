//! Core services shared by the GUI and the background helpers: database state,
//! configuration, IPC, TOTP, password rules and desktop integration.

pub mod ipc;
pub mod config;
pub mod db;
pub mod desktop;
pub mod password_rules;
pub mod simple_icons;
pub mod totp;
