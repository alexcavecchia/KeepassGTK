//! Persistent application configuration.
//!
//! The settings are stored as JSON in `$XDG_CONFIG_HOME/keepassgtk/config.json`
//! (falling back to `~/.config`), created with defaults on first start. Missing
//! or unknown fields fall back to [`Config::default`], so partial configuration
//! files remain valid. The module also synchronizes the XDG autostart entry and
//! derives the PBKDF2-SHA-256 secret used by the optional UI lock.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    // Appearance / database
    pub theme: String, // "system", "light", "dark"
    pub password_length: usize,
    pub last_database: String,
    pub recent_databases: Vec<String>,
    /// Paths the user opened with "do not add to recent databases". They stay
    /// hidden from the recents popover even though they update `last_database`
    /// (needed to unlock the same vault again after locking).
    pub hidden_recent_databases: Vec<String>,

    // General / startup
    pub single_instance: bool,
    pub start_with_system: bool,
    pub start_minimized: bool,
    pub minimize_after_unlock: bool,
    pub remember_last_databases: bool,
    pub recent_databases_count: u32,
    pub load_previous_databases: bool,
    pub remember_key_files: bool,
    pub show_expiring_entries: bool,
    pub expiring_entries_days: u32,

    // General / interface
    pub show_tray_icon: bool,
    pub keep_in_background: bool,

    // General / file management
    pub auto_save: bool,
    /// Delay (in minutes) used by the database settings auto-save option.
    pub auto_save_delay_min: u32,
    pub auto_save_on_lock: bool,
    pub auto_save_non_data_on_lock: bool,
    pub auto_reload_on_external_change: bool,
    pub backup_before_save: bool,
    pub backup_destination: String,
    pub use_alternative_save: bool,
    pub alternative_save_method: u32,

    // General / entry management
    pub confirm_move_to_recycle_bin: bool,
    pub copy_on_double_click: bool,
    pub open_url_on_double_click: bool,

    // Auto-type
    pub autotype_title_matching: bool,
    pub autotype_url_matching: bool,
    pub autotype_ask_before: bool,
    pub autotype_hide_expired: bool,
    pub autotype_relock: bool,
    pub autotype_global_shortcut: String,
    pub autotype_remember_entry_secs: u32,
    pub autotype_start_delay_ms: u32,
    pub autotype_key_delay_ms: u32,

    // Security
    pub clear_clipboard: bool,
    pub clipboard_timeout: u64, // seconds
    pub lock_on_inactivity: bool,
    pub lock_timeout_seconds: u64,
    pub clear_search: bool,
    pub clear_search_minutes: u32,
    pub quick_unlock: bool,
    pub lock_on_session_lock: bool,
    pub lock_on_minimize: bool,
    pub hide_empty_password_placeholders: bool,
    pub hide_passwords_while_editing: bool,
    pub hide_passwords_in_preview: bool,
    pub hide_usernames: bool,
    pub hide_totp_in_preview: bool,
    pub hide_notes_in_preview: bool,
    pub download_favicons: bool,

    /// Keep the database decrypted in memory when the UI is locked, so the
    /// Secret Service bridge and the browser extension keep working.
    pub keep_database_open: bool,
    /// PBKDF2-HMAC-SHA256 hash of the UI lock password/PIN. Empty when the
    /// user has not defined one; the UI then falls back to a full lock.
    pub ui_lock_hash: String,
    /// Hex encoded salt used by [`ui_lock_hash`](Self::ui_lock_hash).
    pub ui_lock_salt: String,
    /// Lock only the interface after the configured idle interval, keeping the
    /// database decrypted for the browser extension and Secret Service.
    pub ui_lock_on_idle: bool,
    /// Idle interval (in seconds) used by [`ui_lock_on_idle`](Self::ui_lock_on_idle).
    pub ui_lock_idle_seconds: u64,
    /// Lock the interface when the window is closed/hidden, so reopening it
    /// from the tray or the GNOME extension shows the lock screen again.
    pub ui_lock_on_hide: bool,

    // Browser integration
    pub browser_integration: bool,
    pub browser_chrome: bool,
    pub browser_firefox: bool,
    pub browser_tor: bool,
    pub browser_edge: bool,
    pub browser_chromium: bool,
    pub browser_vivaldi: bool,
    pub browser_brave: bool,
    pub browser_ask_unlock: bool,
    pub browser_match_url_scheme: bool,
    pub browser_best_match_only: bool,
    pub browser_allow_expired: bool,
    pub browser_search_all_databases: bool,
    pub browser_notify: bool,

    // SSH agent
    pub ssh_agent: bool,
    pub ssh_auth_sock_override: String,
    pub ssh_sk_provider_override: String,

    // KeeShare
    pub keeshare_import: bool,
    pub keeshare_export: bool,
    pub keeshare_show_only_warnings: bool,
    pub keeshare_signer: String,
    pub keeshare_fingerprint: String,

    // Secret Service integration
    pub secret_service: bool,
    pub secret_service_notify: bool,
    pub secret_service_confirm_read: bool,
    pub secret_service_confirm_delete: bool,
    pub secret_service_unlock_before_search: bool,
    /// When enabled, only the executables in [`Config::secret_service_allowed_apps`]
    /// may talk to the Secret Service (empty list = nobody).
    pub secret_service_whitelist_enabled: bool,
    /// Executable paths (`/usr/bin/firefox`) or names (`firefox`) allowed to
    /// use the Secret Service. Ignored unless the whitelist is enabled.
    pub secret_service_allowed_apps: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            password_length: 20,
            last_database: String::new(),
            recent_databases: Vec::new(),
            hidden_recent_databases: Vec::new(),

            single_instance: true,
            start_with_system: true,
            start_minimized: true,
            minimize_after_unlock: true,
            remember_last_databases: true,
            recent_databases_count: 1,
            load_previous_databases: true,
            remember_key_files: true,
            show_expiring_entries: true,
            expiring_entries_days: 3,

            show_tray_icon: true,
            keep_in_background: true,

            auto_save: true,
            auto_save_delay_min: 5,
            auto_save_on_lock: false,
            auto_save_non_data_on_lock: false,
            auto_reload_on_external_change: true,
            backup_before_save: true,
            backup_destination: "{DB_FILENAME}.old.kdbx".into(),
            use_alternative_save: false,
            alternative_save_method: 0,

            confirm_move_to_recycle_bin: true,
            copy_on_double_click: true,
            open_url_on_double_click: true,

            autotype_title_matching: true,
            autotype_url_matching: true,
            autotype_ask_before: true,
            autotype_hide_expired: false,
            autotype_relock: false,
            autotype_global_shortcut: String::new(),
            autotype_remember_entry_secs: 15,
            autotype_start_delay_ms: 500,
            autotype_key_delay_ms: 25,

            clear_clipboard: true,
            clipboard_timeout: 60,
            lock_on_inactivity: false,
            lock_timeout_seconds: 240,
            clear_search: true,
            clear_search_minutes: 5,
            quick_unlock: true,
            lock_on_session_lock: false,
            lock_on_minimize: false,
            hide_empty_password_placeholders: false,
            hide_passwords_while_editing: true,
            hide_passwords_in_preview: true,
            hide_usernames: false,
            hide_totp_in_preview: false,
            hide_notes_in_preview: false,
            download_favicons: true,

            keep_database_open: false,
            ui_lock_hash: String::new(),
            ui_lock_salt: String::new(),
            ui_lock_on_idle: false,
            ui_lock_idle_seconds: 300,
            ui_lock_on_hide: false,

            browser_integration: true,
            browser_chrome: false,
            browser_firefox: true,
            browser_tor: false,
            browser_edge: false,
            browser_chromium: false,
            browser_vivaldi: false,
            browser_brave: false,
            browser_ask_unlock: true,
            browser_match_url_scheme: true,
            browser_best_match_only: false,
            browser_allow_expired: false,
            browser_search_all_databases: true,
            browser_notify: false,

            ssh_agent: false,
            ssh_auth_sock_override: String::new(),
            ssh_sk_provider_override: String::new(),

            keeshare_import: false,
            keeshare_export: false,
            keeshare_show_only_warnings: true,
            keeshare_signer: String::new(),
            keeshare_fingerprint: String::new(),

            secret_service: false,
            secret_service_notify: false,
            secret_service_confirm_read: false,
            secret_service_confirm_delete: false,
            secret_service_unlock_before_search: true,
            secret_service_whitelist_enabled: false,
            secret_service_allowed_apps: Vec::new(),
        }
    }
}

fn config_home() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        })
}

/// Directory that holds KeepassGTK configuration and state files.
pub fn config_dir() -> PathBuf {
    config_home().join("keepassgtk")
}

fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// Path of the XDG autostart entry (`~/.config/autostart/keepassgtk.desktop`).
///
/// Inside a Flatpak sandbox `XDG_CONFIG_HOME` points to `~/.var/app/<id>/config`,
/// which the desktop environment does not read. There the entry must be written
/// to the real `~/.config/autostart` (allowed by `--filesystem=home`).
pub fn autostart_path() -> PathBuf {
    if std::env::var("FLATPAK_ID").is_ok() {
        return PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".config")
            .join("autostart")
            .join("keepassgtk.desktop");
    }
    config_home().join("autostart").join("keepassgtk.desktop")
}

fn autostart_command(start_minimized: bool) -> String {
    let mut command = if let Ok(id) = std::env::var("FLATPAK_ID") {
        format!("flatpak run {id}")
    } else {
        let executable = std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "keepassgtk".into());
        // Quote only a filesystem path that contains spaces.
        if executable.starts_with('/') && executable.contains(' ') {
            format!("\"{executable}\"")
        } else {
            executable
        }
    };
    if start_minimized {
        command.push_str(" --minimized");
    }
    command
}

/// System-wide autostart entry installed by
/// `keepassgtk-libpam-gnome-keyring` (`/etc/xdg/autostart/keepassgtk.desktop`).
///
/// The package uses it to start KeepassGTK minimized after login so the PAM
/// module can unlock the database in the background. The per-user entry has
/// higher XDG priority, so `Hidden=true` in `~/.config/autostart` disables the
/// system-wide one when the user turns the option off.
fn system_autostart_path() -> PathBuf {
    PathBuf::from("/etc/xdg/autostart/keepassgtk.desktop")
}

fn write_autostart(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::read_to_string(path).ok().as_deref() != Some(content) {
        let _ = fs::write(path, content);
    }
}

/// Keep `~/.config/autostart/keepassgtk.desktop` in sync with `start_with_system`.
///
/// The entry is created (or refreshed) when the option is enabled. When it is
/// disabled the user entry is removed, or replaced with a `Hidden=true` stub
/// while a package-installed system-wide entry exists, so the checkbox in
/// Preferences always matches the real login behavior.
pub fn sync_autostart(cfg: &Config) {
    let path = autostart_path();
    if !cfg.start_with_system {
        if system_autostart_path().exists() {
            // A same-named entry in ~/.config/autostart overrides the one in
            // /etc/xdg/autostart; Hidden=true turns it off.
            let content = "[Desktop Entry]\n\
                           Type=Application\n\
                           Name=KeepassGTK\n\
                           Comment=KeepassGTK password manager\n\
                           Exec=keepassgtk\n\
                           Hidden=true\n";
            write_autostart(&path, content);
        } else if path.exists() {
            let _ = fs::remove_file(&path);
        }
        return;
    }
    let exec = autostart_command(cfg.start_minimized);
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=KeepassGTK\n\
         Comment=KeepassGTK password manager\n\
         Exec={exec}\n\
         Icon=io.github.keepassgtk.KeepassGTK\n\
         Terminal=false\n\
         StartupNotify=false\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=3\n"
    );
    write_autostart(&path, &content);
}

/// Forgets the remembered last database when its file is no longer on disk.
///
/// Clears `last_database` and removes the path from the recent (and hidden)
/// lists so the application starts on the welcome page instead of asking to
/// unlock a vault that disappeared. Returns `true` when `cfg` changed.
pub fn forget_missing_last_database(cfg: &mut Config) -> bool {
    let path = cfg.last_database.clone();
    if path.is_empty() || std::path::Path::new(&path).is_file() {
        return false;
    }
    cfg.last_database.clear();
    cfg.recent_databases.retain(|entry| entry != &path);
    cfg.hidden_recent_databases.retain(|entry| entry != &path);
    true
}

/// Startup check: loads the configuration, forgets a last database whose file
/// disappeared, and persists the change when needed.
pub fn check_startup_database() {
    let mut cfg = load();
    if forget_missing_last_database(&mut cfg) {
        let _ = save(&cfg);
    }
}

/// Loads the configuration, returning defaults when the file is missing,
/// unreadable or contains invalid JSON.
pub fn load() -> Config {
    let path = config_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Writes the configuration as pretty JSON, creating the config directory
/// when needed.
pub fn save(cfg: &Config) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let s = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, s).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// UI lock secret
// ---------------------------------------------------------------------------

/// PBKDF2-HMAC-SHA256 rounds. The secret only protects the interface while the
/// vault stays open for other applications, so this is a convenience lock and
/// not the place for the expensive KDBX KDF.
const UI_LOCK_ROUNDS: u32 = 200_000;

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

/// PBKDF2-HMAC-SHA256 with a 32 byte output (one block).
fn pbkdf2_sha256(secret: &str, salt: &[u8]) -> [u8; 32] {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    type HmacSha256 = Hmac<Sha256>;

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u = mac.finalize().into_bytes();
    let mut t = u;

    for _ in 1..UI_LOCK_ROUNDS {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
        mac.update(&u);
        u = mac.finalize().into_bytes();
        for (acc, byte) in t.iter_mut().zip(u.iter()) {
            *acc ^= byte;
        }
    }

    t.into()
}

/// Creates a new salt/hash pair for the UI lock password or PIN.
pub fn new_ui_lock_secret(secret: &str) -> (String, String) {
    use rand::RngCore;

    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let hash = pbkdf2_sha256(secret, &salt);
    (hex_encode(&hash), hex_encode(&salt))
}

/// Stores a new UI lock password/PIN in `cfg`.
pub fn set_ui_lock_secret(cfg: &mut Config, secret: &str) {
    let (hash, salt) = new_ui_lock_secret(secret);
    cfg.ui_lock_hash = hash;
    cfg.ui_lock_salt = salt;
}

/// Removes the UI lock password/PIN from `cfg`.
pub fn clear_ui_lock_secret(cfg: &mut Config) {
    cfg.ui_lock_hash.clear();
    cfg.ui_lock_salt.clear();
}

/// True when a UI lock password/PIN has been configured.
pub fn has_ui_lock_secret() -> bool {
    !load().ui_lock_hash.is_empty()
}

/// Verifies a typed UI lock password/PIN against the stored hash.
pub fn verify_ui_lock_secret(secret: &str) -> bool {
    let cfg = load();
    let Some(salt) = hex_decode(&cfg.ui_lock_salt) else {
        return false;
    };
    let expected = hex_decode(&cfg.ui_lock_hash);
    let Some(expected) = expected else {
        return false;
    };
    let actual = pbkdf2_sha256(secret, &salt);
    // Constant-time comparison, even though the hash is not a secret.
    let mut diff = actual.len() ^ expected.len();
    for (a, b) in actual.iter().zip(expected.iter()) {
        diff |= (a ^ b) as usize;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_lock_secret_round_trips() {
        let (hash, salt) = new_ui_lock_secret("1234");
        let cfg = Config {
            ui_lock_hash: hash,
            ui_lock_salt: salt,
            ..Config::default()
        };
        let salt = hex_decode(&cfg.ui_lock_salt).unwrap();
        assert_eq!(hex_encode(&pbkdf2_sha256("1234", &salt)), cfg.ui_lock_hash);
        assert_ne!(hex_encode(&pbkdf2_sha256("4321", &salt)), cfg.ui_lock_hash);
    }

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 1, 15, 16, 127, 128, 255];
        assert_eq!(hex_decode(&hex_encode(&bytes)).unwrap(), bytes);
        assert!(hex_decode("abc").is_none());
    }

    #[test]
    fn forget_missing_last_database_clears_gone_file() {
        let missing = std::env::temp_dir().join(format!(
            "keepassgtk-missing-{}.kdbx",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        let path = missing.to_string_lossy().to_string();
        let mut cfg = Config {
            last_database: path.clone(),
            recent_databases: vec![path.clone(), "/tmp/other.kdbx".into()],
            hidden_recent_databases: vec![path.clone()],
            ..Config::default()
        };
        assert!(forget_missing_last_database(&mut cfg));
        assert!(cfg.last_database.is_empty());
        assert_eq!(cfg.recent_databases, vec!["/tmp/other.kdbx".to_string()]);
        assert!(cfg.hidden_recent_databases.is_empty());
    }

    #[test]
    fn forget_missing_last_database_keeps_existing_file() {
        let existing = std::env::temp_dir().join(format!(
            "keepassgtk-existing-{}.kdbx",
            std::process::id()
        ));
        std::fs::write(&existing, b"db").unwrap();
        let path = existing.to_string_lossy().to_string();
        let mut cfg = Config {
            last_database: path.clone(),
            recent_databases: vec![path.clone()],
            ..Config::default()
        };
        assert!(!forget_missing_last_database(&mut cfg));
        assert_eq!(cfg.last_database, path);
        assert_eq!(cfg.recent_databases, vec![path]);
        let _ = std::fs::remove_file(&existing);
    }
}
