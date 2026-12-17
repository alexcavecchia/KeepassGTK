//! Database state and operations.
//!
//! A single process-wide `Mutex<Option<DbHandle>>` owns the parsed database,
//! its path and its key material. Every public function locks the mutex for the
//! duration of one operation and returns plain values to the caller, so GTK
//! code never touches the database directly. The mutex is not reentrant: do not
//! call one `db::*` function from inside another while the guard is held.
//!
//! KDBX 4 databases are read and written; KDBX 2/3 handles are marked read-only
//! and [`writable`] rejects mutations. TOTP tokens live in the canonical `otp`
//! entry attribute, and the batch helpers (`set_entry_otp_in_memory`, ...) let
//! importers change many entries and call [`save`] once at the end instead of
//! re-encrypting the vault per token.

use std::fs::File;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use keepass::db::Database;
use keepass::DatabaseKey;

use crate::core::password_rules::PasswordRules;

pub struct DbHandle {
    pub path: PathBuf,
    pub password: String,
    pub keyfile: Option<PathBuf>,
    pub db: Database,
}

static DB: OnceLock<Mutex<Option<DbHandle>>> = OnceLock::new();
/// Set whenever a database is opened outside the UI (for example from the
/// Secret Service unlock path) so the window can refresh itself.
static DB_OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set when the open happened through IPC/Secret Service rather than the unlock
/// screen, so a visible window can go back to the tray ("minimize after
/// unlock") without hiding it after a manual unlock.
static BACKGROUND_UNLOCK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn cell() -> &'static Mutex<Option<DbHandle>> {
    DB.get_or_init(|| Mutex::new(None))
}

/// True while a database is loaded (locked or unlocked).
pub fn is_open() -> bool {
    cell().lock().unwrap().is_some()
}

/// Consume the "database was opened" notification (used by the UI to refresh
/// after a Secret Service unlock).
pub fn take_open_event() -> bool {
    DB_OPENED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Mark the next unlock as coming from the background (IPC/Secret Service).
pub fn mark_background_unlock() {
    BACKGROUND_UNLOCK.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Undo [`mark_background_unlock`] when the unlock did not succeed.
pub fn clear_background_unlock() {
    BACKGROUND_UNLOCK.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Consume the "unlocked in the background" notification.
pub fn take_background_unlock() -> bool {
    BACKGROUND_UNLOCK.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Friendly explanation shown when a database cannot be written back.
///
/// The `keepass` crate only re-encodes KDBX 4 files, so KDBX 2/3 databases are
/// opened read-only. Losing edits silently would be much worse than refusing
/// the save.
pub const READONLY_MESSAGE: &str = "This database is in an old format (KDBX 3) that \
KeepassGTK cannot save. Open it in KeePassXC, use \"Database > Change Database Format\" \
to convert it to KDBX 4 and try again.";

fn is_writable_db(db: &Database) -> bool {
    matches!(
        db.config.version,
        keepass::config::DatabaseVersion::KDB4(_)
    )
}

fn writable(h: &DbHandle) -> Result<(), String> {
    if is_writable_db(&h.db) {
        Ok(())
    } else {
        Err(crate::i18n::tr(READONLY_MESSAGE).into())
    }
}

/// True when the open database is read-only (an old KDBX version).
pub fn is_readonly() -> bool {
    let guard = cell().lock().unwrap();
    guard.as_ref().map(|h| !is_writable_db(&h.db)).unwrap_or(false)
}

/// Human readable notice for the current database, if it is read-only.
///
/// Kept short on purpose: it is shown in an `AdwToast`, which ellipsizes long
/// text. The full explanation lives in [`READONLY_MESSAGE`] and is displayed
/// in the error dialog when a save is attempted.
pub fn readonly_message() -> Option<String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    if is_writable_db(&h.db) {
        None
    } else {
        Some(crate::i18n::tr_fmt(
            "Database {} is open read-only — convert it to KDBX 4 to save.",
            &[h.db.config.version.to_string()],
        ))
    }
}

fn remember_database(path: &PathBuf, remember: bool) {
    let mut cfg = crate::core::config::load();
    let display = path.to_string_lossy().to_string();
    cfg.last_database = display.clone();
    cfg.recent_databases.retain(|entry| entry != &display);
    cfg.hidden_recent_databases.retain(|entry| entry != &display);
    if remember {
        cfg.recent_databases.insert(0, display);
        let limit = cfg.recent_databases_count.max(1) as usize;
        cfg.recent_databases.truncate(limit);
    } else {
        // Kept out of the visible recents, but still remembered as the last
        // database so the vault can be unlocked again after locking.
        cfg.hidden_recent_databases.insert(0, display);
    }
    let _ = crate::core::config::save(&cfg);
}

fn open_key(password: &str, keyfile: Option<&PathBuf>) -> Result<DatabaseKey, String> {
    let mut key = DatabaseKey::new().with_password(password);
    if let Some(keyfile) = keyfile {
        let mut file = File::open(keyfile).map_err(|e| e.to_string())?;
        key = key.with_keyfile(&mut file).map_err(|e| e.to_string())?;
    }
    Ok(key)
}

/// Opens a database with a master password and remembers it in the recent
/// databases list.
pub fn open(path: PathBuf, password: String) -> Result<(), String> {
    open_with_options(path, password, None, true)
}

/// Opens a database protected by a password and a key file.
pub fn open_with_keyfile(
    path: PathBuf,
    password: String,
    keyfile: Option<PathBuf>,
) -> Result<(), String> {
    open_with_options(path, password, keyfile, true)
}

/// Opens a database. When `remember` is false the vault is not added to the
/// recent databases list (it still becomes the last database).
pub fn open_with_options(
    path: PathBuf,
    password: String,
    keyfile: Option<PathBuf>,
    remember: bool,
) -> Result<(), String> {
    let mut file = File::open(&path).map_err(|e| e.to_string())?;
    let key = open_key(&password, keyfile.as_ref())?;
    let db = Database::open(&mut file, key).map_err(|e| e.to_string())?;
    *cell().lock().unwrap() = Some(DbHandle {
        path: path.clone(),
        password,
        keyfile,
        db,
    });
    DB_OPENED.store(true, std::sync::atomic::Ordering::SeqCst);
    remember_database(&path, remember);
    Ok(())
}

/// Creates a new empty KDBX 4 database and makes it the current one.
pub fn create(path: PathBuf, password: String) -> Result<(), String> {
    create_with_options(path, password, true)
}

/// Creates a database. When `remember` is false the new vault is not added to
/// the recent databases list (it still becomes the last database).
pub fn create_with_options(path: PathBuf, password: String, remember: bool) -> Result<(), String> {
    let config = keepass::config::DatabaseConfig::default();
    let db = Database::new(config);
    let mut handle = DbHandle {
        path: path.clone(),
        password,
        keyfile: None,
        db,
    };
    save_handle(&mut handle)?;
    *cell().lock().unwrap() = Some(handle);
    DB_OPENED.store(true, std::sync::atomic::Ordering::SeqCst);
    remember_database(&path, remember);
    Ok(())
}

fn save_handle(h: &mut DbHandle) -> Result<(), String> {
    // Refuse early: an unsupported version would fail after creating the temp
    // file, and the caller may already have mutated the in-memory database.
    writable(h)?;
    // Write to a sibling temporary file first so a failed save (unsupported
    // database version, full disk, ...) never truncates the original file.
    let mut tmp = h.path.clone();
    let file_name = h
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("database");
    tmp.set_file_name(format!(".{}.tmp", file_name));
    let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
    let key = open_key(&h.password, h.keyfile.as_ref())?;
    if let Err(error) = h.db.save(&mut file, key) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(error.to_string());
    }
    let _ = file.sync_all();
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &h.path).map_err(|e| e.to_string())
}

/// Saves the current database atomically: a temporary file is written,
/// flushed, chmod 600 and renamed over the original.
pub fn save() -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    if let Some(h) = guard.as_mut() {
        save_handle(h)
    } else {
        Err("No database open".into())
    }
}

/// Drops the open database and its key material from memory.
pub fn lock() {
    *cell().lock().unwrap() = None;
}

/// Saves the pending changes and copies the database file to `destination`.
pub fn save_copy(destination: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    save_handle(h)?;
    let destination = PathBuf::from(destination);
    std::fs::copy(&h.path, &destination).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            &destination,
            std::fs::Permissions::from_mode(0o600),
        );
    }
    Ok(())
}

/// Merges another database file into the open one, appending its groups and
/// root entries. Returns the number of entries brought over.
pub fn merge_database(path: PathBuf, password: String) -> Result<usize, String> {
    let mut file = File::open(&path).map_err(|e| e.to_string())?;
    let key = DatabaseKey::new().with_password(&password);
    let other = Database::open(&mut file, key).map_err(|e| e.to_string())?;
    fn count(group: &keepass::db::Group) -> usize {
        group.entries.len() + group.groups.iter().map(count).sum::<usize>()
    }
    let total = count(&other.root);
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.db.root.entries.extend(other.root.entries);
    h.db.root.groups.extend(other.root.groups);
    save_handle(h)?;
    Ok(total)
}

/// Path of the currently open database, if any.
pub fn path() -> Option<PathBuf> {
    cell().lock().unwrap().as_ref().map(|h| h.path.clone())
}

#[derive(Clone)]
pub struct EntryInfo {
    pub group: String,
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: String,
    pub notes: String,
    pub otp: String,
    pub autotype_sequence: Option<String>,
    pub expires: bool,
    pub favorite: bool,
    pub passkey: bool,
    pub has_attachment: bool,
    pub icon_id: Option<usize>,
    /// Symbolic icon name chosen in the editor, if any.
    pub icon_name: Option<String>,
    pub custom_icon_uuid: Option<String>,
    pub uuid: String,
}

/// Custom attribute shown in the entry editor (Extra Attributes).
#[derive(Clone, Default)]
pub struct CustomField {
    pub name: String,
    pub value: String,
    pub protected: bool,
}

/// Attachment staged by the entry editor.
#[derive(Clone, Default)]
pub struct AttachmentDraft {
    pub name: String,
    pub size: usize,
    pub data: Option<Vec<u8>>,
    pub removed: bool,
}

/// Everything the entry editor can change.
///
/// Kept separate from [`EntryInfo`] so the list/browser paths keep only the
/// fields they need.
#[derive(Clone, Default)]
pub struct EntryEdit {
    pub uuid: String,
    pub group: String,
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: String,
    pub notes: String,
    pub otp: String,
    pub tags: Vec<String>,
    pub expires: bool,
    pub expiry: String,
    pub autotype_enabled: bool,
    pub autotype_inherit: bool,
    pub autotype_sequence: String,
    pub autotype_associations: Vec<(String, Option<String>)>,
    pub icon_id: Option<usize>,
    /// Name of a freedesktop symbolic icon chosen in the editor, stored as
    /// custom data so it survives in databases other apps can read.
    pub icon_name: Option<String>,
    pub custom_icon_index: Option<usize>,
    pub custom_icon_new: Option<Vec<u8>>,
    pub foreground_color: Option<String>,
    pub background_color: Option<String>,
    pub custom_fields: Vec<CustomField>,
    pub attachments: Vec<AttachmentDraft>,
    pub browser_hide: bool,
    pub browser_skip_autosubmit: bool,
    pub browser_http_auth_only: bool,
    pub browser_never_http_auth: bool,
    pub browser_additional_urls: Vec<String>,
    pub exclude_from_reports: bool,
    /// Per-entry password rules for sites that restrict the accepted
    /// characters (Follow rules required by the site/application).
    pub password_rules: PasswordRules,
    pub plugin_data: Vec<(String, String)>,
    pub created: Option<String>,
    pub modified: Option<String>,
    pub accessed: Option<String>,
}

const STANDARD_FIELDS: &[&str] = &[
    "Title", "UserName", "Password", "URL", "Notes", "otp", "TOTP Seed", "TOTP",
];
const BROWSER_DATA_KEYS: &[&str] = &[
    "KPXC_BROWSER_HIDE",
    "KPXC_BROWSER_SKIP_AUTOSUBMIT",
    "KPXC_BROWSER_HTTP_AUTH_ONLY",
    "KPXC_BROWSER_NEVER_HTTP_AUTH",
    "KPXC_BROWSER_ADDITIONAL_URLS",
];
const PASSWORD_RULES_KEY: &str = "KPGTK_PASSWORD_RULES";

/// Entry custom data the app owns itself.
///
/// These keys are not user "plugin data": the editor must not list them, and
/// saving an entry must not delete them while it replaces the user's custom
/// fields — `KPGTK_ICON` in particular is written by the very same save.
fn is_app_managed_key(key: &str) -> bool {
    key.starts_with("attachment:")
        || key == "KPGTK_ICON"
        || key == PASSWORD_RULES_KEY
        || BROWSER_DATA_KEYS.contains(&key)
}

fn field_value_string(value: &keepass::db::Value) -> String {
    match value {
        keepass::db::Value::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        keepass::db::Value::Unprotected(text) => text.clone(),
        keepass::db::Value::Protected(secret) => {
            String::from_utf8_lossy(secret.unsecure()).into_owned()
        }
    }
}

fn custom_data_string(entry: &keepass::db::Entry, key: &str) -> Option<String> {
    entry
        .custom_data
        .items
        .get(key)
        .and_then(|item| item.value.as_ref())
        .map(field_value_string)
}

fn custom_data_flag(entry: &keepass::db::Entry, key: &str) -> bool {
    custom_data_string(entry, key)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn attachment_size(data: &str) -> usize {
    base64::decode(data).map(|bytes| bytes.len()).unwrap_or(0)
}

impl EntryEdit {
    /// Creates an empty entry edit for `group` with auto-type enabled.
    pub fn new(group: &str) -> Self {
        Self {
            group: group.to_string(),
            autotype_enabled: true,
            autotype_inherit: true,
            exclude_from_reports: false,
            ..Default::default()
        }
    }

    /// Builds an entry edit from an existing entry (used by duplicate and
    /// the editor).
    pub fn from_info(info: &EntryInfo) -> Self {
        Self {
            uuid: info.uuid.clone(),
            group: info.group.clone(),
            title: info.title.clone(),
            username: info.username.clone(),
            password: info.password.clone(),
            url: info.url.clone(),
            notes: info.notes.clone(),
            otp: info.otp.clone(),
            icon_id: info.icon_id,
            autotype_inherit: info.autotype_sequence.is_none(),
            autotype_sequence: info.autotype_sequence.clone().unwrap_or_default(),
            ..Self::new(&info.group)
        }
    }
}

/// Full editor data for an entry, including fields not exposed by [`EntryInfo`].
pub fn entry_edit(uuid: &str) -> Option<EntryEdit> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let entry = find_entry(&h.db.root, uuid)?;
    let autotype = entry.autotype.clone().unwrap_or_default();

    let custom_fields = entry
        .fields
        .iter()
        .filter(|(key, _)| !STANDARD_FIELDS.contains(&key.as_str()))
        .map(|(key, value)| CustomField {
            name: key.clone(),
            value: field_value_string(value),
            protected: matches!(value, keepass::db::Value::Protected(_)),
        })
        .collect();

    let attachments = entry
        .custom_data
        .items
        .iter()
        .filter_map(|(key, item)| {
            let name = key.strip_prefix("attachment:")?;
            let size = item.value.as_ref().map(field_value_string).map(|data| attachment_size(&data)).unwrap_or(0);
            Some(AttachmentDraft { name: name.to_string(), size, data: None, removed: false })
        })
        .collect();

    let plugin_data = entry
        .custom_data
        .items
        .iter()
        .filter(|(key, _)| !is_app_managed_key(key))
        .filter_map(|(key, item)| {
            item.value.as_ref().map(|value| (key.clone(), field_value_string(value)))
        })
        .collect();

    let custom_icon_index = entry.custom_icon_uuid.and_then(|uuid| {
        h.db.meta
            .custom_icons
            .icons
            .iter()
            .position(|icon| icon.uuid == uuid)
    });

    Some(EntryEdit {
        uuid: entry.uuid.to_string(),
        group: group_of(&h.db.root, uuid).unwrap_or_default(),
        title: entry.get_title().unwrap_or("").to_string(),
        username: entry.get_username().unwrap_or("").to_string(),
        password: entry.get_password().unwrap_or("").to_string(),
        url: entry.get_url().unwrap_or("").to_string(),
        notes: entry.get("Notes").unwrap_or("").to_string(),
        otp: entry.get("otp").unwrap_or("").to_string(),
        tags: entry.tags.clone(),
        expires: entry.times.expires,
        expiry: entry
            .times
            .get_expiry()
            .map(|time| time.to_string())
            .unwrap_or_default(),
        autotype_enabled: autotype.enabled,
        autotype_inherit: autotype.sequence.is_none(),
        autotype_sequence: autotype.sequence.unwrap_or_default(),
        autotype_associations: autotype
            .associations
            .into_iter()
            .map(|association| {
                (
                    association.window.unwrap_or_default(),
                    association.sequence,
                )
            })
            .collect(),
        icon_id: entry.icon_id,
        icon_name: custom_data_string(entry, "KPGTK_ICON").filter(|name| !name.is_empty()),
        custom_icon_index,
        custom_icon_new: None,
        foreground_color: entry.foreground_color.as_ref().map(|color| color.to_string()),
        background_color: entry.background_color.as_ref().map(|color| color.to_string()),
        custom_fields,
        attachments,
        browser_hide: custom_data_flag(entry, "KPXC_BROWSER_HIDE"),
        browser_skip_autosubmit: custom_data_flag(entry, "KPXC_BROWSER_SKIP_AUTOSUBMIT"),
        browser_http_auth_only: custom_data_flag(entry, "KPXC_BROWSER_HTTP_AUTH_ONLY"),
        browser_never_http_auth: custom_data_flag(entry, "KPXC_BROWSER_NEVER_HTTP_AUTH"),
        browser_additional_urls: custom_data_string(entry, "KPXC_BROWSER_ADDITIONAL_URLS")
            .map(|value| {
                value
                    .split(['\n', ','])
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        exclude_from_reports: entry.quality_check == Some(false),
        password_rules: custom_data_string(entry, PASSWORD_RULES_KEY)
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default(),
        plugin_data,
        created: entry.times.get("CreationTime").map(|time| time.to_string()),
        modified: entry.times.get("LastModificationTime").map(|time| time.to_string()),
        accessed: entry.times.get("LastAccessTime").map(|time| time.to_string()),
    })
}

/// Raw bytes of an attachment stored on an entry, decoded from custom data.
pub fn attachment_data(uuid: &str, name: &str) -> Option<Vec<u8>> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let entry = find_entry(&h.db.root, uuid)?;
    let key = format!("attachment:{name}");
    let value = custom_data_string(entry, &key)?;
    base64::decode(value.trim()).ok()
}

/// Raw bytes of the custom icon with the given UUID, if it exists.
pub fn custom_icon_data(uuid: &str) -> Option<Vec<u8>> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    h.db
        .meta
        .custom_icons
        .icons
        .iter()
        .find(|icon| icon.uuid.to_string() == uuid)
        .map(|icon| icon.data.clone())
}

/// Custom icons stored in the database, with their index (used by the editor).
pub fn custom_icons() -> Vec<(usize, Vec<u8>)> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    h.db.meta
        .custom_icons
        .icons
        .iter()
        .enumerate()
        .map(|(index, icon)| (index, icon.data.clone()))
        .collect()
}

/// A group as shown in the sidebar.
#[derive(Clone, Default)]
pub struct GroupInfo {
    pub path: String,
    pub name: String,
}

/// Every group in the database.
pub fn group_infos() -> Vec<GroupInfo> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    let mut out = Vec::new();
    fn walk(prefix: &str, g: &keepass::db::Group, out: &mut Vec<GroupInfo>) {
        for child in &g.groups {
            let path = if prefix.is_empty() {
                child.name.clone()
            } else {
                format!("{prefix}/{}", child.name)
            };
            out.push(GroupInfo {
                path: path.clone(),
                name: child.name.clone(),
            });
            walk(&path, child, out);
        }
    }
    walk("", &h.db.root, &mut out);
    out
}

/// Path of the database recycle bin group, when it has one. Used to tell the
/// user whether deleting a group moves it to the bin or removes it for good.
pub fn recycle_bin_path() -> Option<String> {
    let guard = cell().lock().ok()?;
    let h = guard.as_ref()?;
    let uuid = h
        .db
        .meta
        .recyclebin_uuid
        .filter(|uuid| h.db.root.group_by_uuid(*uuid).is_some())
        .or_else(|| find_group_uuid_by_names(&h.db.root, &["Lixeira", "Recycle Bin"]))?;
    group_path_in_tree(&h.db.root, uuid, "")
}

fn group_of(group: &keepass::db::Group, uuid: &str) -> Option<String> {
    fn walk(prefix: &str, group: &keepass::db::Group, uuid: &str) -> Option<String> {
        if group.entries.iter().any(|entry| entry.uuid.to_string() == uuid) {
            return Some(prefix.to_string());
        }
        for child in &group.groups {
            let path = if prefix.is_empty() {
                child.name.clone()
            } else {
                format!("{prefix}/{}", child.name)
            };
            if let Some(found) = walk(&path, child, uuid) {
                return Some(found);
            }
        }
        None
    }
    walk("", group, uuid)
}

fn set_custom_data(entry: &mut keepass::db::Entry, key: &str, value: Option<String>) {
    if let Some(value) = value {
        entry.custom_data.items.insert(
            key.to_string(),
            keepass::db::CustomDataItem {
                value: Some(keepass::db::Value::Unprotected(value)),
                last_modification_time: None,
            },
        );
    } else {
        entry.custom_data.items.remove(key);
    }
}

fn browser_flag(value: bool) -> Option<String> {
    if value {
        Some("1".to_string())
    } else {
        None
    }
}

/// Create or update an entry from the editor and keep it in memory.
///
/// Callers save the database afterwards, exactly like [`add_entry`] and
/// [`update_entry`] do.
pub fn save_entry_edit(edit: &EntryEdit) -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let is_new = edit.uuid.is_empty();

    let entry = if is_new {
        let target = if edit.group.is_empty() {
            &mut h.db.root
        } else {
            h.db.root
                .group_by_path_mut(&edit.group.split('/').collect::<Vec<_>>())
                .ok_or("Group not found")?
        };
        target.entries.push(keepass::db::Entry::new());
        target.entries.last_mut().ok_or("Could not create entry")?
    } else {
        find_entry_mut(&mut h.db.root, &edit.uuid).ok_or("Entry not found")?
    };

    entry.fields.insert("Title".into(), keepass::db::Value::Unprotected(edit.title.clone()));
    entry.fields.insert("UserName".into(), keepass::db::Value::Unprotected(edit.username.clone()));
    entry.fields.insert("Password".into(), keepass::db::Value::Protected(edit.password.clone().into()));
    if edit.url.is_empty() {
        entry.fields.remove("URL");
    } else {
        entry.fields.insert("URL".into(), keepass::db::Value::Unprotected(edit.url.clone()));
    }
    if edit.notes.is_empty() {
        entry.fields.remove("Notes");
    } else {
        entry.fields.insert("Notes".into(), keepass::db::Value::Unprotected(edit.notes.clone()));
    }
    if edit.otp.is_empty() {
        entry.fields.remove("otp");
    } else {
        entry.fields.insert("otp".into(), keepass::db::Value::Unprotected(edit.otp.clone()));
    }

    entry.tags = edit.tags.clone();
    entry.times.expires = edit.expires;
    if edit.expires {
        if let Ok(time) = edit.expiry.parse() {
            entry.times.set_expiry(time);
        }
    } else {
        entry.times.times.remove("ExpiryTime");
    }

    entry.autotype = Some(keepass::db::AutoType {
        enabled: edit.autotype_enabled,
        sequence: if edit.autotype_inherit || edit.autotype_sequence.is_empty() {
            None
        } else {
            Some(edit.autotype_sequence.clone())
        },
        associations: edit
            .autotype_associations
            .iter()
            .filter(|(window, _)| !window.is_empty())
            .map(|(window, sequence)| keepass::db::AutoTypeAssociation {
                window: Some(window.clone()),
                sequence: sequence.clone().filter(|value| !value.is_empty()),
            })
            .collect(),
    });

    entry.icon_id = edit.icon_id;
    set_custom_data(
        entry,
        "KPGTK_ICON",
        edit.icon_name
            .clone()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty()),
    );
    entry.foreground_color = edit.foreground_color.as_deref().and_then(|value| value.parse().ok());
    entry.background_color = edit.background_color.as_deref().and_then(|value| value.parse().ok());
    entry.quality_check = Some(!edit.exclude_from_reports);

    if let Some(data) = &edit.custom_icon_new {
        h.db.meta.custom_icons.icons.push(keepass::db::Icon {
            uuid: uuid::Uuid::new_v4(),
            data: data.clone(),
        });
        entry.custom_icon_uuid = h.db.meta.custom_icons.icons.last().map(|icon| icon.uuid);
    } else if let Some(index) = edit.custom_icon_index {
        entry.custom_icon_uuid = h.db.meta.custom_icons.icons.get(index).map(|icon| icon.uuid);
    } else {
        entry.custom_icon_uuid = None;
    }

    let existing_custom: Vec<String> = entry
        .fields
        .keys()
        .filter(|key| !STANDARD_FIELDS.contains(&key.as_str()))
        .cloned()
        .collect();
    for key in existing_custom {
        entry.fields.remove(&key);
    }
    for field in &edit.custom_fields {
        if field.name.trim().is_empty() || STANDARD_FIELDS.contains(&field.name.as_str()) {
            continue;
        }
        let value = if field.protected {
            keepass::db::Value::Protected(field.value.clone().into())
        } else {
            keepass::db::Value::Unprotected(field.value.clone())
        };
        entry.fields.insert(field.name.clone(), value);
    }

    set_custom_data(entry, "KPXC_BROWSER_HIDE", browser_flag(edit.browser_hide));
    set_custom_data(entry, "KPXC_BROWSER_SKIP_AUTOSUBMIT", browser_flag(edit.browser_skip_autosubmit));
    set_custom_data(entry, "KPXC_BROWSER_HTTP_AUTH_ONLY", browser_flag(edit.browser_http_auth_only));
    set_custom_data(entry, "KPXC_BROWSER_NEVER_HTTP_AUTH", browser_flag(edit.browser_never_http_auth));
    set_custom_data(
        entry,
        "KPXC_BROWSER_ADDITIONAL_URLS",
        if edit.browser_additional_urls.is_empty() {
            None
        } else {
            Some(edit.browser_additional_urls.join("\n"))
        },
    );

    if edit.password_rules == PasswordRules::default() {
        set_custom_data(entry, PASSWORD_RULES_KEY, None);
    } else if let Ok(json) = serde_json::to_string(&edit.password_rules) {
        set_custom_data(entry, PASSWORD_RULES_KEY, Some(json));
    }

    for attachment in &edit.attachments {
        let key = format!("attachment:{}", attachment.name);
        if attachment.removed {
            entry.custom_data.items.remove(&key);
        } else if let Some(data) = &attachment.data {
            entry.custom_data.items.insert(
                key,
                keepass::db::CustomDataItem {
                    value: Some(keepass::db::Value::Unprotected(base64::encode(data))),
                    last_modification_time: None,
                },
            );
        }
    }

    let existing_plugins: Vec<String> = entry
        .custom_data
        .items
        .keys()
        .filter(|key| !is_app_managed_key(key))
        .cloned()
        .collect();
    for key in existing_plugins {
        entry.custom_data.items.remove(&key);
    }
    for (key, value) in &edit.plugin_data {
        if key.trim().is_empty() || is_app_managed_key(key) {
            continue;
        }
        entry.custom_data.items.insert(
            key.clone(),
            keepass::db::CustomDataItem {
                value: Some(keepass::db::Value::Unprotected(value.clone())),
                last_modification_time: None,
            },
        );
    }

    Ok(entry.uuid.to_string())
}

/// All entries in the database with their group path, in depth-first order.
pub fn all_entries() -> Vec<EntryInfo> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![]; };
    let mut out = Vec::new();
    fn walk(group_path: String, g: &keepass::db::Group, out: &mut Vec<EntryInfo>) {
        for e in &g.entries {
            out.push(EntryInfo {
                group: group_path.clone(),
                title: e.get_title().unwrap_or("").to_string(),
                username: e.get_username().unwrap_or("").to_string(),
                password: e.get_password().unwrap_or("").to_string(),
                url: e.get_url().unwrap_or("").to_string(),
                notes: e.get("Notes").unwrap_or("").to_string(),
                otp: e.get("otp").unwrap_or("").to_string(),
                autotype_sequence: e.autotype.as_ref().and_then(|a| a.sequence.clone()),
                expires: e.times.expires,
                favorite: e.tags.iter().any(|tag| tag.eq_ignore_ascii_case("Favorite")),
                passkey: is_passkey_entry(e),
                has_attachment: e
                    .custom_data
                    .items
                    .keys()
                    .any(|key| key.starts_with("attachment:")),
                icon_id: e.icon_id,
                icon_name: custom_data_string(e, "KPGTK_ICON").filter(|name| !name.is_empty()),
                custom_icon_uuid: e.custom_icon_uuid.map(|uuid| uuid.to_string()),
                uuid: e.uuid.to_string(),
            });
        }
        for child in &g.groups {
            let p = if group_path.is_empty() { child.name.clone() } else { format!("{}/{}", group_path, child.name) };
            walk(p, child, out);
        }
    }
    walk(String::new(), &h.db.root, &mut out);
    out
}

/// Full paths of every group below the root, in depth-first order.
pub fn group_names() -> Vec<String> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![]; };
    let mut out = Vec::new();
    fn walk(prefix: String, g: &keepass::db::Group, out: &mut Vec<String>) {
        for child in &g.groups {
            let p = if prefix.is_empty() { child.name.clone() } else { format!("{}/{}", prefix, child.name) };
            out.push(p.clone());
            walk(p, child, out);
        }
    }
    // root's children
    for child in &h.db.root.groups {
        let p = child.name.clone();
        out.push(p.clone());
        walk(p, child, &mut out);
    }
    out
}

/// A group as exposed to the browser extension.
#[derive(Clone)]
pub struct GroupNode {
    pub name: String,
    pub uuid: String,
    pub children: Vec<GroupNode>,
}

/// Stable identifier of the open database.
///
/// KeePassXC derives the browser integration hash from the root group UUID;
/// doing the same keeps associations stable when the file is moved or renamed.
pub fn root_uuid() -> Option<String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    Some(h.db.root.uuid.to_string().replace('-', "").to_ascii_lowercase())
}

/// Full group tree, matching the shape used by `get-database-groups`.
pub fn group_tree() -> Option<GroupNode> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    fn convert(g: &keepass::db::Group) -> GroupNode {
        GroupNode {
            name: g.name.clone(),
            uuid: g.uuid.to_string(),
            children: g.groups.iter().map(convert).collect(),
        }
    }
    Some(convert(&h.db.root))
}

/// Path (relative to the root group) of the group with the given UUID.
pub fn group_path_by_uuid(uuid: &str) -> Option<String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    if h.db.root.uuid.to_string() == uuid {
        return Some(String::new());
    }
    fn walk(prefix: &str, g: &keepass::db::Group, uuid: &str) -> Option<String> {
        for child in &g.groups {
            let path = if prefix.is_empty() {
                child.name.clone()
            } else {
                format!("{prefix}/{}", child.name)
            };
            if child.uuid.to_string() == uuid {
                return Some(path);
            }
            if let Some(found) = walk(&path, child, uuid) {
                return Some(found);
            }
        }
        None
    }
    walk("", &h.db.root, uuid)
}

/// UUID of a group referenced by its path (relative to the root group).
pub fn group_uuid_by_path(path: &str) -> Option<String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    if path.is_empty() {
        return Some(h.db.root.uuid.to_string());
    }
    let parts = path.split('/').collect::<Vec<_>>();
    h.db.root
        .group_by_path(&parts)
        .map(|g| g.uuid.to_string())
}

/// Find the first group whose leaf name matches `name` and return its path.
pub fn find_group_path_by_name(name: &str) -> Option<String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    fn walk(prefix: &str, g: &keepass::db::Group, name: &str) -> Option<String> {
        for child in &g.groups {
            let path = if prefix.is_empty() {
                child.name.clone()
            } else {
                format!("{prefix}/{}", child.name)
            };
            if child.name == name || child.name.eq_ignore_ascii_case(name) {
                return Some(path);
            }
            if let Some(found) = walk(&path, child, name) {
                return Some(found);
            }
        }
        None
    }
    walk("", &h.db.root, name)
}

/// Create any missing groups in `path` and return the UUID of the leaf group.
pub fn ensure_group_path(path: &str) -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let parts = path
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return Ok(h.db.root.uuid.to_string());
    }
    fn ensure(g: &mut keepass::db::Group, parts: &[&str]) -> String {
        let name = parts[0];
        let index = match g
            .groups
            .iter()
            .position(|child| child.name == name || child.name.eq_ignore_ascii_case(name))
        {
            Some(index) => index,
            None => {
                g.groups.push(keepass::db::Group::new(name));
                g.groups.len() - 1
            }
        };
        if parts.len() == 1 {
            g.groups[index].uuid.to_string()
        } else {
            ensure(&mut g.groups[index], &parts[1..])
        }
    }
    Ok(ensure(&mut h.db.root, &parts))
}

/// Entry information looked up by UUID.
pub fn entry_info_by_uuid(uuid: &str) -> Option<EntryInfo> {
    all_entries().into_iter().find(|entry| entry.uuid == uuid)
}

/// Custom fields stored by the browser extension (`KPH: <name>`).
pub fn custom_fields(uuid: &str) -> Vec<(String, String)> {
    fn value_string(value: &keepass::db::Value) -> String {
        match value {
            keepass::db::Value::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            keepass::db::Value::Unprotected(text) => text.clone(),
            keepass::db::Value::Protected(secret) => {
                String::from_utf8_lossy(secret.unsecure()).into_owned()
            }
        }
    }
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    fn find<'a>(g: &'a keepass::db::Group, uuid: &str) -> Option<&'a keepass::db::Entry> {
        if let Some(entry) = g.entries.iter().find(|entry| entry.uuid.to_string() == uuid) {
            return Some(entry);
        }
        g.groups.iter().find_map(|child| find(child, uuid))
    }
    let Some(entry) = find(&h.db.root, uuid) else { return vec![] };
    entry
        .fields
        .iter()
        .filter(|(key, _)| key.starts_with("KPH: "))
        .map(|(key, value)| (key.clone(), value_string(value)))
        .collect()
}

/// Reads the TOTP settings of an entry, supporting every layout KeePassXC
/// recognizes: the `otp` attribute, the legacy `TOTP Seed`/`TOTP Settings`
/// pair and the KeePass2 `TimeOtp-*` attributes.
fn entry_totp_config(entry: &keepass::db::Entry) -> Option<crate::core::totp::TotpConfig> {
    use crate::core::totp::{self, Algorithm, TotpConfig};

    if let Some(settings) = entry.get("TOTP Settings") {
        let seed = entry.get("TOTP Seed").unwrap_or("");
        if let Some(config) = totp::parse_with_settings(seed, settings) {
            return Some(config);
        }
    }

    if let Some(raw) = entry.get("otp") {
        if let Some(config) = totp::parse_config(raw) {
            return Some(config);
        }
    }

    if let Some(secret) = entry.get("TimeOtp-Secret-Base32") {
        let mut config = TotpConfig::new(secret)?;
        if let Some(algorithm) = entry.get("TimeOtp-Algorithm") {
            config.algorithm = Algorithm::from_name(algorithm);
        }
        if let Some(digits) = entry.get("TimeOtp-Length") {
            config.digits = digits.trim().parse().ok()?;
        }
        if let Some(period) = entry.get("TimeOtp-Period") {
            config.period = period.trim().parse().ok()?;
        }
        if config.digits == 0 || config.digits > 10 || config.period == 0 {
            return None;
        }
        return Some(config);
    }

    // A few plugins store the URI in an attribute simply called `TOTP`.
    if let Some(raw) = entry.get("TOTP") {
        return totp::parse_config(raw);
    }

    // KeeOtp-style separate attributes.
    if let Some(seed) = entry.get("TOTP Seed") {
        if let Some(settings) = entry.get("TOTP Settings") {
            return totp::parse_with_settings(seed, settings);
        }
        return totp::parse_config(seed);
    }

    None
}

/// TOTP settings for an entry, if it has a valid token configured.
pub fn totp_config_for_uuid(uuid: &str) -> Option<crate::core::totp::TotpConfig> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let entry = find_entry(&h.db.root, uuid)?;
    entry_totp_config(entry)
}

/// Current TOTP code for an entry, if it has a valid `otp` attribute.
pub fn totp_for_uuid(uuid: &str) -> Option<String> {
    totp_config_for_uuid(uuid)?.code()
}

/// Stores (or clears) the TOTP settings of an entry. The canonical `otp`
/// attribute is written; the legacy seed/settings attributes are removed so
/// that the two layouts cannot disagree.
pub fn set_entry_otp(uuid: &str, otp: &str) -> Result<(), String> {
    set_entry_otp_in_memory(uuid, otp)?;
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    save_handle(h)
}

/// [`set_entry_otp`] without writing the database. Used by the importer, which
/// changes many entries and saves once at the end instead of encrypting the
/// whole vault per token.
pub fn set_entry_otp_in_memory(uuid: &str, otp: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    entry.fields.remove("TOTP Seed");
    entry.fields.remove("TOTP Settings");
    entry.fields.remove("TimeOtp-Secret-Base32");
    entry.fields.remove("TimeOtp-Algorithm");
    entry.fields.remove("TimeOtp-Length");
    entry.fields.remove("TimeOtp-Period");
    if otp.trim().is_empty() {
        entry.fields.remove("otp");
    } else {
        entry.fields.insert("otp".into(), keepass::db::Value::Unprotected(otp.trim().to_string()));
    }
    Ok(())
}

/// Every entry that currently has a usable TOTP token, in database order.
pub fn totp_entries() -> Vec<EntryInfo> {
    let mut entries: Vec<EntryInfo> = all_entries()
        .into_iter()
        .filter(|entry| totp_config_for_uuid(&entry.uuid).is_some())
        .collect();
    // The overview lists tokens alphabetically so a large database stays
    // navigable without searching.
    entries.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.username.to_lowercase().cmp(&b.username.to_lowercase()))
    });
    entries
}

/// Group created for passkeys when the extension does not configure one.
pub const PASSKEY_DEFAULT_GROUP: &str = "KeepassGTK-Browser Passkeys";

/// A passkey credential stored in an entry.
#[derive(Clone)]
pub struct PasskeyInfo {
    pub uuid: String,
    pub title: String,
    pub username: String,
    pub url: String,
    pub relying_party: String,
    pub credential_id: String,
    pub user_handle: String,
    pub private_key_pem: String,
    pub flag_be: bool,
    pub flag_bs: bool,
    /// The entry has a `KPEX_PASSKEY_USER_HANDLE` attribute, even if empty.
    /// KeePassXC uses the attribute's presence (not its value) to decide
    /// whether a credential is discoverable.
    pub has_user_handle: bool,
}

fn bool_attribute(entry: &keepass::db::Entry, name: &str) -> bool {
    match entry.get(name) {
        Some(value) => value == "1" || value.eq_ignore_ascii_case("true"),
        None => true,
    }
}

/// Name used by StrongBox and by KeePassXC before 2.7.7 for the credential
/// ID. KeePassXC still reads it for compatibility, so both layouts must be
/// accepted or passkeys created by StrongBox stay invisible.
const LEGACY_CREDENTIAL_ID: &str = "KPEX_PASSKEY_GENERATED_USER_ID";

/// True when the entry stores a passkey in any supported layout.
///
/// KeePassXC's `hasPasskey()` accepts any `KPEX_PASSKEY*` attribute; mirror
/// that instead of requiring one specific field, so StrongBox entries and
/// entries with only a `Passkey` tag are still recognized.
fn is_passkey_entry(entry: &keepass::db::Entry) -> bool {
    entry
        .fields
        .keys()
        .any(|key| key.starts_with("KPEX_PASSKEY"))
        || entry
            .tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case("Passkey"))
}

/// Parse a passkey entry into [`PasskeyInfo`].
///
/// Returns `None` when the entry is not a passkey or cannot be used for
/// signing (missing credential ID or private key).
fn passkey_info(entry: &keepass::db::Entry) -> Option<PasskeyInfo> {
    if !is_passkey_entry(entry) {
        return None;
    }
    let credential_id = entry
        .get(LEGACY_CREDENTIAL_ID)
        .or_else(|| entry.get("KPEX_PASSKEY_CREDENTIAL_ID"))?;
    let private_key_pem = entry.get("KPEX_PASSKEY_PRIVATE_KEY_PEM")?;
    if credential_id.is_empty() || private_key_pem.is_empty() {
        return None;
    }
    // StrongBox writes `KPXC_PASSKEY_USERNAME`; modern KeePassXC writes
    // `KPEX_PASSKEY_USERNAME`. Fall back to the regular user name so
    // credentials created by other tools still show an account.
    let username = entry
        .get("KPXC_PASSKEY_USERNAME")
        .or_else(|| entry.get("KPEX_PASSKEY_USERNAME"))
        .or_else(|| entry.get_username())
        .unwrap_or("");
    Some(PasskeyInfo {
        uuid: entry.uuid.to_string(),
        title: entry.get_title().unwrap_or("").to_string(),
        username: username.to_string(),
        url: entry.get_url().unwrap_or("").to_string(),
        relying_party: entry
            .get("KPEX_PASSKEY_RELYING_PARTY")
            .unwrap_or("")
            .to_string(),
        credential_id: credential_id.to_string(),
        user_handle: entry
            .get("KPEX_PASSKEY_USER_HANDLE")
            .unwrap_or("")
            .to_string(),
        private_key_pem: private_key_pem.to_string(),
        flag_be: bool_attribute(entry, "KPEX_PASSKEY_FLAG_BE"),
        flag_bs: bool_attribute(entry, "KPEX_PASSKEY_FLAG_BS"),
        has_user_handle: entry.get("KPEX_PASSKEY_USER_HANDLE").is_some(),
    })
}

/// Every passkey credential in the current database.
pub fn passkeys() -> Vec<PasskeyInfo> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    fn walk(group: &keepass::db::Group, out: &mut Vec<PasskeyInfo>) {
        out.extend(group.entries.iter().filter_map(passkey_info));
        for child in &group.groups {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(&h.db.root, &mut out);
    out
}

/// Relying party IDs are case-insensitive and may be stored with a trailing
/// dot (fully qualified form).
fn normalize_rp_id(value: &str) -> String {
    value.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Passkey credentials registered for one relying party.
pub fn passkeys_for_relying_party(rp_id: &str) -> Vec<PasskeyInfo> {
    let wanted = normalize_rp_id(rp_id);
    passkeys()
        .into_iter()
        .filter(|entry| normalize_rp_id(&entry.relying_party) == wanted)
        .collect()
}

/// Store a new passkey entry and save the database.
///
/// The passkey attributes match KeePassXC's `KPEX_PASSKEY_*` names so both
/// applications can read and update the same credentials.
pub fn add_passkey_entry(info: PasskeyInfo, group_path: &str) -> Result<String, String> {
    if group_path.trim().is_empty() {
        return Err("No group provided".into());
    }
    ensure_group_path(group_path)?;
    let parts: Vec<&str> = group_path
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let group = if parts.is_empty() {
        &mut h.db.root
    } else {
        h.db.root
            .group_by_path_mut(&parts)
            .ok_or("Group not found")?
    };

    let mut entry = keepass::db::Entry::new();
    entry.fields.insert(
        "Title".into(),
        keepass::db::Value::Unprotected(info.title.clone()),
    );
    entry.fields.insert(
        "UserName".into(),
        keepass::db::Value::Unprotected(info.username.clone()),
    );
    if !info.url.is_empty() {
        entry.fields.insert(
            "URL".into(),
            keepass::db::Value::Unprotected(info.url.clone()),
        );
    }
    entry.fields.insert(
        "KPEX_PASSKEY_USERNAME".into(),
        keepass::db::Value::Unprotected(info.username),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_CREDENTIAL_ID".into(),
        keepass::db::Value::Protected(info.credential_id.into()),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_PRIVATE_KEY_PEM".into(),
        keepass::db::Value::Protected(info.private_key_pem.into()),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_RELYING_PARTY".into(),
        keepass::db::Value::Unprotected(info.relying_party),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_USER_HANDLE".into(),
        keepass::db::Value::Protected(info.user_handle.into()),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_FLAG_BE".into(),
        keepass::db::Value::Unprotected(if info.flag_be { "1" } else { "0" }.into()),
    );
    entry.fields.insert(
        "KPEX_PASSKEY_FLAG_BS".into(),
        keepass::db::Value::Unprotected(if info.flag_bs { "1" } else { "0" }.into()),
    );
    entry.tags.push("Passkey".into());

    let uuid = entry.uuid.to_string();
    group.entries.push(entry);
    save_handle(h)?;
    Ok(uuid)
}

/// Adds an entry to `group_path` (empty means the root) without saving.
pub fn add_entry(info: EntryInfo, group_path: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let mut entry = keepass::db::Entry::new();
    entry.fields.insert("Title".into(), keepass::db::Value::Unprotected(info.title.clone()));
    entry.fields.insert("UserName".into(), keepass::db::Value::Unprotected(info.username.clone()));
    entry.fields.insert("Password".into(), keepass::db::Value::Protected(info.password.clone().into()));
    if !info.url.is_empty() {
        entry.fields.insert("URL".into(), keepass::db::Value::Unprotected(info.url.clone()));
    }
    if !info.notes.is_empty() {
        entry.fields.insert("Notes".into(), keepass::db::Value::Unprotected(info.notes.clone()));
    }
    if !info.otp.is_empty() {
        entry.fields.insert("otp".into(), keepass::db::Value::Unprotected(info.otp.clone()));
    }
    // find group
    let target = if group_path.is_empty() {
        &mut h.db.root
    } else {
        h.db.root.group_by_path_mut(&group_path.split('/').collect::<Vec<_>>())
            .ok_or("Group not found")?
    };
    target.entries.push(entry);
    Ok(())
}

/// Adds a group below `parent_path` (empty means the root) without saving.
pub fn add_group(name: &str, parent_path: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let parent = if parent_path.is_empty() {
        &mut h.db.root
    } else {
        h.db.root.group_by_path_mut(&parent_path.split('/').collect::<Vec<_>>())
            .ok_or("Parent group not found")?
    };
    parent.groups.push(keepass::db::Group::new(name));
    Ok(())
}

/// Database name and description from the metadata section.
pub fn meta() -> Option<(String, String)> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    Some((
        h.db.meta.database_name.clone().unwrap_or_default(),
        h.db.meta.database_description.clone().unwrap_or_default(),
    ))
}

/// Updates the database name and description and saves.
pub fn set_meta(name: &str, description: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.db.meta.database_name = if name.is_empty() { None } else { Some(name.to_string()) };
    h.db.meta.database_description = if description.is_empty() { None } else { Some(description.to_string()) };
    save_handle(h)
}

/// Keys used to store per-database settings in the database custom data.
const SETTING_DISPLAY_NAME: &str = "KPXC_DATABASE_NAME";
const SETTING_COLOR: &str = "KPXC_DATABASE_COLOR";
const SETTING_ICON: &str = "KPXC_DATABASE_ICON";
const SETTING_SECRET_ENABLED: &str = "KPXC_SECRET_SERVICE_ENABLED";
const SETTING_SECRET_GROUP: &str = "KPXC_SECRET_SERVICE_GROUP";
const SETTING_HISTORY_ITEMS: &str = "KPXC_HISTORY_LIMIT_ITEMS";
const SETTING_HISTORY_SIZE: &str = "KPXC_HISTORY_LIMIT_SIZE";
const BROWSER_KEY_PREFIX: &str = "KPXC_BROWSER_KEY_";

fn meta_custom_data(h: &DbHandle, key: &str) -> Option<String> {
    h.db.meta
        .custom_data
        .items
        .get(key)
        .and_then(|item| item.value.as_ref())
        .map(field_value_string)
}

fn set_meta_custom_data(h: &mut DbHandle, key: &str, value: Option<&str>) {
    match value {
        Some(value) => {
            h.db.meta.custom_data.items.insert(
                key.to_string(),
                keepass::db::CustomDataItem {
                    value: Some(keepass::db::Value::Unprotected(value.to_string())),
                    last_modification_time: None,
                },
            );
        }
        None => {
            h.db.meta.custom_data.items.remove(key);
        }
    }
}

/// Settings shown by the database settings dialog.
#[derive(Clone, Debug)]
pub struct DatabaseSettings {
    pub name: String,
    pub description: String,
    pub default_username: String,
    pub display_name: String,
    pub color: String,
    pub icon: i32,
    pub history_limit_items: bool,
    pub history_max_items: u32,
    pub history_limit_size: bool,
    pub history_max_size_mb: u32,
    pub recycle_bin: bool,
    pub compression: bool,
    pub secret_service_enabled: bool,
    /// Group path relative to the root (empty means the root group).
    pub secret_service_group: String,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            default_username: String::new(),
            display_name: String::new(),
            color: String::new(),
            icon: 0,
            history_limit_items: true,
            history_max_items: 10,
            history_limit_size: true,
            history_max_size_mb: 6,
            recycle_bin: true,
            compression: true,
            secret_service_enabled: true,
            secret_service_group: String::new(),
        }
    }
}

/// Reads the extended database settings stored in the metadata and custom
/// data sections.
pub fn database_settings() -> Option<DatabaseSettings> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let meta = &h.db.meta;
    Some(DatabaseSettings {
        name: meta.database_name.clone().unwrap_or_default(),
        description: meta.database_description.clone().unwrap_or_default(),
        default_username: meta.default_username.clone().unwrap_or_default(),
        display_name: meta_custom_data(h, SETTING_DISPLAY_NAME).unwrap_or_default(),
        color: meta_custom_data(h, SETTING_COLOR).unwrap_or_default(),
        icon: meta_custom_data(h, SETTING_ICON)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0),
        history_limit_items: meta_custom_data(h, SETTING_HISTORY_ITEMS)
            .map(|value| value != "0")
            .unwrap_or(true),
        history_max_items: meta.history_max_items.unwrap_or(10) as u32,
        history_limit_size: meta_custom_data(h, SETTING_HISTORY_SIZE)
            .map(|value| value != "0")
            .unwrap_or(true),
        history_max_size_mb: meta
            .history_max_size
            .map(|size| (size / (1024 * 1024)) as u32)
            .unwrap_or(6),
        recycle_bin: meta.recyclebin_enabled.unwrap_or(true),
        compression: matches!(
            h.db.config.compression_config,
            keepass::config::CompressionConfig::GZip
        ),
        secret_service_enabled: meta_custom_data(h, SETTING_SECRET_ENABLED)
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(true),
        secret_service_group: meta_custom_data(h, SETTING_SECRET_GROUP).unwrap_or_default(),
    })
}

/// Writes the extended database settings and saves.
pub fn save_database_settings(settings: &DatabaseSettings) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.db.meta.database_name = if settings.name.is_empty() {
        None
    } else {
        Some(settings.name.clone())
    };
    h.db.meta.database_description = if settings.description.is_empty() {
        None
    } else {
        Some(settings.description.clone())
    };
    h.db.meta.default_username = if settings.default_username.is_empty() {
        None
    } else {
        Some(settings.default_username.clone())
    };
    h.db.meta.history_max_items = settings
        .history_limit_items
        .then_some(settings.history_max_items as usize);
    h.db.meta.history_max_size = settings
        .history_limit_size
        .then_some(settings.history_max_size_mb as usize * 1024 * 1024);
    set_meta_custom_data(
        h,
        SETTING_HISTORY_ITEMS,
        Some(if settings.history_limit_items { "1" } else { "0" }),
    );
    set_meta_custom_data(
        h,
        SETTING_HISTORY_SIZE,
        Some(if settings.history_limit_size { "1" } else { "0" }),
    );
    h.db.meta.recyclebin_enabled = Some(settings.recycle_bin);
    h.db.config.compression_config = if settings.compression {
        keepass::config::CompressionConfig::GZip
    } else {
        keepass::config::CompressionConfig::None
    };

    set_meta_custom_data(
        h,
        SETTING_DISPLAY_NAME,
        (!settings.display_name.is_empty()).then_some(settings.display_name.as_str()),
    );
    set_meta_custom_data(
        h,
        SETTING_COLOR,
        (!settings.color.is_empty()).then_some(settings.color.as_str()),
    );
    set_meta_custom_data(h, SETTING_ICON, Some(&settings.icon.to_string()));
    set_meta_custom_data(
        h,
        SETTING_SECRET_ENABLED,
        Some(if settings.secret_service_enabled { "1" } else { "0" }),
    );
    set_meta_custom_data(
        h,
        SETTING_SECRET_GROUP,
        (!settings.secret_service_group.is_empty())
            .then_some(settings.secret_service_group.as_str()),
    );
    save_handle(h)
}

/// A stored browser integration key.
#[derive(Clone, Debug)]
pub struct BrowserKey {
    pub id: String,
    pub key: String,
    pub created: String,
}

/// Browser integration keys stored in the database, sorted by association
/// identifier.
pub fn browser_keys() -> Vec<BrowserKey> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else {
        return vec![];
    };
    let mut keys: Vec<BrowserKey> = h
        .db
        .meta
        .custom_data
        .items
        .iter()
        .filter_map(|(name, item)| {
            let id = name.strip_prefix(BROWSER_KEY_PREFIX)?;
            let value = item
                .value
                .as_ref()
                .map(field_value_string)
                .unwrap_or_default();
            let (key, stored_time) = value.rsplit_once(':').unwrap_or((value.as_str(), ""));
            Some(BrowserKey {
                id: id.to_string(),
                key: key.to_string(),
                created: if stored_time.is_empty() {
                    item.last_modification_time
                        .map(|time| time.format("%d/%m/%Y %H:%M").to_string())
                        .unwrap_or_default()
                } else {
                    stored_time.to_string()
                },
            })
        })
        .collect();
    keys.sort_by(|a, b| a.id.cmp(&b.id));
    keys
}

/// Removes the given browser integration keys and saves.
pub fn remove_browser_keys(ids: &[String]) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    for id in ids {
        h.db.meta
            .custom_data
            .items
            .remove(&format!("{BROWSER_KEY_PREFIX}{id}"));
    }
    save_handle(h)
}

/// Removes every browser integration key from the database.
pub fn clear_browser_keys() -> Result<(), String> {
    let ids: Vec<String> = browser_keys().into_iter().map(|key| key.id).collect();
    remove_browser_keys(&ids)
}

/// Remove the per-entry browser settings (including KeePassHTTP legacy data).
pub fn forget_entry_browser_settings() -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    fn clear(group: &mut keepass::db::Group) {
        for entry in &mut group.entries {
            entry
                .custom_data
                .items
                .retain(|key, _| !key.starts_with("KPXC_BROWSER_") && !key.starts_with("KPH:"));
        }
        for child in &mut group.groups {
            clear(child);
        }
    }
    clear(&mut h.db.root);
    save_handle(h)
}

/// Number of entries carrying legacy KeePassHTTP custom data.
pub fn keepasshttp_entry_count() -> usize {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return 0 };
    fn count(group: &keepass::db::Group) -> usize {
        let own = group
            .entries
            .iter()
            .filter(|entry| entry.custom_data.items.keys().any(|key| key.starts_with("KPH:")))
            .count();
        own + group.groups.iter().map(count).sum::<usize>()
    }
    count(&h.db.root)
}

/// Convert legacy KeePassHTTP fields into regular entry custom fields.
pub fn convert_keepasshttp_data() -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    fn convert(group: &mut keepass::db::Group) -> usize {
        let mut converted = 0;
        for entry in &mut group.entries {
            let legacy: Vec<(String, keepass::db::CustomDataItem)> = entry
                .custom_data
                .items
                .iter()
                .filter(|(key, _)| key.starts_with("KPH:"))
                .map(|(key, item)| (key.clone(), item.clone()))
                .collect();
            for (key, item) in legacy {
                entry.custom_data.items.remove(&key);
                let new_key = key.trim_start_matches("KPH:").trim().to_string();
                if !new_key.is_empty() {
                    entry.custom_data.items.insert(new_key, item);
                    converted += 1;
                }
            }
        }
        converted
            + group
                .groups
                .iter_mut()
                .map(convert)
                .sum::<usize>()
    }
    let converted = convert(&mut h.db.root);
    if converted > 0 {
        save_handle(h)?;
    }
    Ok(converted)
}

/// Regenerate the root group UUID (used by the browser integration hash).
pub fn update_root_uuid() -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.db.root.uuid = uuid::Uuid::new_v4();
    let uuid = h.db.root.uuid.to_string().replace('-', "").to_ascii_lowercase();
    save_handle(h)?;
    Ok(uuid)
}

/// Custom icons together with the number of entries referencing them.
pub fn custom_icon_usage() -> Vec<(usize, Vec<u8>, usize)> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    fn collect_refs(group: &keepass::db::Group, refs: &mut std::collections::HashMap<String, usize>) {
        for entry in &group.entries {
            if let Some(uuid) = entry.custom_icon_uuid {
                *refs.entry(uuid.to_string()).or_default() += 1;
            }
        }
        for child in &group.groups {
            collect_refs(child, refs);
        }
    }
    let mut refs = std::collections::HashMap::new();
    collect_refs(&h.db.root, &mut refs);
    h.db
        .meta
        .custom_icons
        .icons
        .iter()
        .enumerate()
        .map(|(index, icon)| {
            let used = refs.get(&icon.uuid.to_string()).copied().unwrap_or(0);
            (index, icon.data.clone(), used)
        })
        .collect()
}

/// Custom icons together with a search label built from the entries that use
/// them. The icon editor filters its "Favicon" grid by these labels.
pub fn custom_icon_labels() -> Vec<(usize, Vec<u8>, String)> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    fn collect(
        group: &keepass::db::Group,
        labels: &mut std::collections::HashMap<String, Vec<String>>,
    ) {
        for entry in &group.entries {
            let Some(uuid) = entry.custom_icon_uuid else {
                continue;
            };
            let mut parts = Vec::new();
            if let Some(title) = entry.get_title().filter(|title| !title.is_empty()) {
                parts.push(title.to_string());
            }
            if let Some(url) = entry.get_url().filter(|url| !url.is_empty()) {
                parts.push(url.to_string());
            }
            if parts.is_empty() {
                continue;
            }
            let label = parts.join(" · ");
            let list = labels.entry(uuid.to_string()).or_default();
            if !list.iter().any(|existing| existing == &label) {
                list.push(label);
            }
        }
        for child in &group.groups {
            collect(child, labels);
        }
    }
    let mut labels = std::collections::HashMap::new();
    collect(&h.db.root, &mut labels);
    h.db
        .meta
        .custom_icons
        .icons
        .iter()
        .enumerate()
        .map(|(index, icon)| {
            let label = labels
                .get(&icon.uuid.to_string())
                .map(|entries| entries.join("   "))
                .unwrap_or_default();
            (index, icon.data.clone(), label)
        })
        .collect()
}

/// Remove custom icons by index, clearing entry references to them.
pub fn remove_custom_icons(indices: &[usize]) -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let mut removed_uuids: Vec<uuid::Uuid> = Vec::new();
    let mut sorted = indices.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    for index in sorted.into_iter().rev() {
        if index < h.db.meta.custom_icons.icons.len() {
            let icon = h.db.meta.custom_icons.icons.remove(index);
            removed_uuids.push(icon.uuid);
        }
    }
    fn clear(group: &mut keepass::db::Group, uuids: &[uuid::Uuid]) {
        for entry in &mut group.entries {
            if entry
                .custom_icon_uuid
                .map(|uuid| uuids.contains(&uuid))
                .unwrap_or(false)
            {
                entry.custom_icon_uuid = None;
            }
        }
        for child in &mut group.groups {
            clear(child, uuids);
        }
    }
    clear(&mut h.db.root, &removed_uuids);
    let count = removed_uuids.len();
    if count > 0 {
        save_handle(h)?;
    }
    Ok(count)
}

/// Remove every custom icon that no entry refers to.
pub fn remove_unused_custom_icons() -> Result<usize, String> {
    let unused: Vec<usize> = custom_icon_usage()
        .into_iter()
        .filter(|(_, _, used)| *used == 0)
        .map(|(index, _, _)| index)
        .collect();
    remove_custom_icons(&unused)
}

/// Read-only information about the database encryption configuration.
#[derive(Clone, Debug, Default)]
pub struct CipherInfo {
    pub outer: String,
    pub inner: String,
    pub kdf: String,
    pub version: String,
}

/// Outer and inner cipher, KDF description and format version of the open
/// database.
pub fn cipher_info() -> Option<CipherInfo> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let config = &h.db.config;
    let outer = match config.outer_cipher_config {
        keepass::config::OuterCipherConfig::AES256 => "AES-256",
        keepass::config::OuterCipherConfig::Twofish => "Twofish",
        keepass::config::OuterCipherConfig::ChaCha20 => "ChaCha20",
    };
    let inner = match config.inner_cipher_config {
        keepass::config::InnerCipherConfig::Plain => crate::i18n::tr("None"),
        keepass::config::InnerCipherConfig::Salsa20 => "Salsa20",
        keepass::config::InnerCipherConfig::ChaCha20 => "ChaCha20",
    };
    let kdf = match &config.kdf_config {
        keepass::config::KdfConfig::Aes { rounds } => {
            crate::i18n::tr_fmt("AES-KDF ({} rounds)", &[rounds.to_string()])
        }
        keepass::config::KdfConfig::Argon2 {
            iterations,
            memory,
            parallelism,
            ..
        } => crate::i18n::tr_fmt(
            "Argon2d (iterations: {}, memory: {} MiB, parallelism: {})",
            &[
                iterations.to_string(),
                (memory / (1024 * 1024)).to_string(),
                parallelism.to_string(),
            ],
        ),
        keepass::config::KdfConfig::Argon2id {
            iterations,
            memory,
            parallelism,
            ..
        } => crate::i18n::tr_fmt(
            "Argon2id (iterations: {}, memory: {} MiB, parallelism: {})",
            &[
                iterations.to_string(),
                (memory / (1024 * 1024)).to_string(),
                parallelism.to_string(),
            ],
        ),
    };
    Some(CipherInfo {
        outer: outer.to_string(),
        inner: inner.to_string(),
        kdf,
        version: config.version.to_string(),
    })
}

/// Changes the outer and inner ciphers and saves the database.
pub fn set_cipher_settings(outer: &str, inner: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.db.config.outer_cipher_config = match outer {
        "Twofish" => keepass::config::OuterCipherConfig::Twofish,
        "ChaCha20" => keepass::config::OuterCipherConfig::ChaCha20,
        _ => keepass::config::OuterCipherConfig::AES256,
    };
    h.db.config.inner_cipher_config = match inner {
        "Salsa20" => keepass::config::InnerCipherConfig::Salsa20,
        "None" => keepass::config::InnerCipherConfig::Plain,
        _ => keepass::config::InnerCipherConfig::ChaCha20,
    };
    save_handle(h)
}

/// True when the open database uses a non-empty master password.
pub fn has_password() -> bool {
    let guard = cell().lock().unwrap();
    guard
        .as_ref()
        .map(|h| !h.password.is_empty())
        .unwrap_or(false)
}

/// Add a key file as an additional protection for the open database.
pub fn add_keyfile(path: PathBuf) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    // Validate that the file can be used before replacing the current key.
    open_key(&h.password, Some(&path))?;
    h.keyfile = Some(path);
    save_handle(h)
}

/// A KeeShare sharing entry, derived from the group custom data.
#[derive(Clone, Debug, Default)]
pub struct ShareInfo {
    pub breadcrumb: String,
    pub kind: String,
    pub path: String,
    pub signer: String,
    pub certificates: String,
}

/// KeeShare/KeePassXC sharing configurations found in group custom data.
pub fn shares() -> Vec<ShareInfo> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![] };
    fn walk(group: &keepass::db::Group, prefix: &str, out: &mut Vec<ShareInfo>) {
        let find = |needle: &str| {
            group
                .custom_data
                .items
                .iter()
                .find(|(key, _)| key.contains(needle))
                .and_then(|(_, item)| item.value.as_ref())
                .map(field_value_string)
                .unwrap_or_default()
        };
        let sharing = group
            .custom_data
            .items
            .keys()
            .any(|key| key.starts_with("KPXC_SHARING") || key.starts_with("KPXC_KEESHARE"));
        if sharing {
            let breadcrumb = if prefix.is_empty() {
                crate::i18n::tr("Root").to_string()
            } else {
                prefix.trim_start_matches('/').to_string()
            };
            out.push(ShareInfo {
                breadcrumb,
                kind: find("TYPE"),
                path: {
                    let path = find("PATH");
                    if path.is_empty() {
                        format!("/{prefix}")
                    } else {
                        path
                    }
                },
                signer: find("SIGNER"),
                certificates: find("CERTIFICATE"),
            });
        }
        for child in &group.groups {
            walk(child, &format!("{prefix}/{}", child.name), out);
        }
    }
    let mut out = Vec::new();
    walk(&h.db.root, "", &mut out);
    out
}

/// Replaces the master password and saves. The caller is responsible for
/// verifying the current password first.
pub fn change_password(new_password: String) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    h.password = new_password;
    save_handle(h)
}

/// Change the master password, verifying the current one first. Used by the
/// Secret Service compatibility interface.
pub fn change_master_password(original: &str, new_password: String) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    if h.password != original {
        return Err(crate::i18n::tr("Incorrect current master password").into());
    }
    h.password = new_password;
    save_handle(h)
}

/// Result of deleting one or more entries.
#[derive(Clone, Copy, Debug)]
pub struct DeleteResult {
    pub count: usize,
    /// True when the entries were moved to the recycle bin instead of being
    /// removed from the database.
    pub to_trash: bool,
}

fn take_entry(g: &mut keepass::db::Group, uuid: &str) -> Option<keepass::db::Entry> {
    if let Some(pos) = g.entries.iter().position(|e| e.uuid.to_string() == uuid) {
        return Some(g.entries.remove(pos));
    }
    for child in &mut g.groups {
        if let Some(entry) = take_entry(child, uuid) {
            return Some(entry);
        }
    }
    None
}

/// Finds the UUID of the first group whose name matches one of `names`.
fn find_group_uuid_by_names(
    g: &keepass::db::Group,
    names: &[&str],
) -> Option<uuid::Uuid> {
    for child in &g.groups {
        if names.iter().any(|name| child.name.eq_ignore_ascii_case(name)) {
            return Some(child.uuid);
        }
        if let Some(found) = find_group_uuid_by_names(child, names) {
            return Some(found);
        }
    }
    None
}

/// Delete entries, moving them to the database recycle bin when it is enabled.
///
/// Databases created by KeePassXC store the recycle bin group UUID in the
/// metadata. When it is missing (or the group no longer exists) a top-level
/// "Recycle Bin" group is created on first use, and the metadata is updated so
/// other clients recognize it too.
pub fn delete_entries(uuids: &[String]) -> Result<DeleteResult, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let use_trash = h.db.meta.recyclebin_enabled.unwrap_or(true);
    let mut trash_uuid = None;
    if use_trash {
        trash_uuid = h
            .db
            .meta
            .recyclebin_uuid
            .filter(|uuid| h.db.root.group_by_uuid(*uuid).is_some());
        if trash_uuid.is_none() {
            trash_uuid = find_group_uuid_by_names(&h.db.root, &["Lixeira", "Recycle Bin"]);
        }
    }

    let mut removed = Vec::new();
    for uuid in uuids {
        if let Some(entry) = take_entry(&mut h.db.root, uuid) {
            removed.push(entry);
        }
    }
    if removed.is_empty() {
        return Err("Entry not found".into());
    }
    let count = removed.len();

    if use_trash {
        let trash_uuid = match trash_uuid {
            Some(uuid) => uuid,
            None => {
                h.db.root.groups.push(keepass::db::Group::new("Recycle Bin"));
                h.db.root
                    .groups
                    .last()
                    .map(|group| group.uuid)
                    .ok_or("Could not create recycle bin")?
            }
        };
        if let Some(trash) = h.db.root.group_by_uuid_mut(trash_uuid) {
            trash.entries.extend(removed);
        }
        h.db.meta.recyclebin_uuid = Some(trash_uuid);
        h.db.meta.recyclebin_enabled = Some(true);
    }

    save_handle(h)?;
    Ok(DeleteResult {
        count,
        to_trash: use_trash,
    })
}

/// Deletes a single entry, moving it to the recycle bin when enabled.
pub fn delete_entry(uuid: &str) -> Result<(), String> {
    delete_entries(&[uuid.to_string()]).map(|_| ())
}

/// Move entries into another group (empty path means the database root).
pub fn move_entries_to_group(uuids: &[String], target_group: &str) -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let parts: Vec<&str> = if target_group.is_empty() {
        Vec::new()
    } else {
        target_group.split('/').collect()
    };
    if h.db.root.group_by_path(&parts).is_none() {
        return Err("Group not found".into());
    }

    let mut moved = Vec::new();
    for uuid in uuids {
        if let Some(entry) = take_entry(&mut h.db.root, uuid) {
            moved.push(entry);
        }
    }
    if moved.is_empty() {
        return Err("Entry not found".into());
    }
    let count = moved.len();
    {
        let target = h
            .db
            .root
            .group_by_path_mut(&parts)
            .ok_or("Group not found")?;
        target.entries.extend(moved);
    }
    save_handle(h)?;
    Ok(count)
}

/// Copy entries into another group (empty path means the database root).
pub fn copy_entries_to_group(uuids: &[String], target_group: &str) -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let parts: Vec<&str> = if target_group.is_empty() {
        Vec::new()
    } else {
        target_group.split('/').collect()
    };
    if h.db.root.group_by_path(&parts).is_none() {
        return Err("Group not found".into());
    }

    let mut copies = Vec::new();
    for uuid in uuids {
        if let Some(entry) = find_entry(&h.db.root, uuid) {
            let mut copy = entry.clone();
            copy.uuid = uuid::Uuid::new_v4();
            copy.times = keepass::db::Times::new();
            copy.history = None;
            if let Some(keepass::db::Value::Unprotected(title)) = copy.fields.get_mut("Title") {
                if !title.is_empty() {
                    title.push_str(" (copy)");
                }
            }
            copies.push(copy);
        }
    }
    if copies.is_empty() {
        return Err("Entry not found".into());
    }
    let count = copies.len();
    {
        let target = h
            .db
            .root
            .group_by_path_mut(&parts)
            .ok_or("Group not found")?;
        target.entries.extend(copies);
    }
    save_handle(h)?;
    Ok(count)
}

fn find_entry_mut<'a>(g: &'a mut keepass::db::Group, uuid: &str) -> Option<&'a mut keepass::db::Entry> {
    for e in &mut g.entries {
        if e.uuid.to_string() == uuid {
            return Some(e);
        }
    }
    for child in &mut g.groups {
        if let Some(e) = find_entry_mut(child, uuid) {
            return Some(e);
        }
    }
    None
}

fn find_entry<'a>(g: &'a keepass::db::Group, uuid: &str) -> Option<&'a keepass::db::Entry> {
    for e in &g.entries {
        if e.uuid.to_string() == uuid {
            return Some(e);
        }
    }
    for child in &g.groups {
        if let Some(e) = find_entry(child, uuid) {
            return Some(e);
        }
    }
    None
}

/// Adds a file as a Base64 attachment to an entry and saves.
pub fn attach_file(uuid: &str, path: &str) -> Result<(), String> {
    let filename = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let b64 = base64::encode(data);
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    let key = format!("attachment:{}", filename);
    entry.custom_data.items.insert(
        key,
        keepass::db::CustomDataItem {
            value: Some(keepass::db::Value::Unprotected(b64)),
            last_modification_time: None,
        },
    );
    save_handle(h)
}

/// Names of the attachments stored on an entry.
pub fn list_attachments(uuid: &str) -> Vec<String> {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return vec![]; };
    let Some(entry) = find_entry(&h.db.root, uuid) else { return vec![]; };
    entry
        .custom_data
        .items
        .keys()
        .filter(|k| k.starts_with("attachment:"))
        .map(|k| k.trim_start_matches("attachment:").to_string())
        .collect()
}

/// Writes one attachment to `dest`.
pub fn save_attachment(uuid: &str, name: &str, dest: &str) -> Result<(), String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref().ok_or("No database open")?;
    let entry = find_entry(&h.db.root, uuid).ok_or("Entry not found")?;
    let key = format!("attachment:{}", name);
    let item = entry.custom_data.items.get(&key).ok_or("Attachment not found")?;
    let b64 = match &item.value {
        Some(keepass::db::Value::Unprotected(s)) => s.clone(),
        _ => return Err("Invalid attachment data".into()),
    };
    let data = base64::decode(b64).map_err(|e| e.to_string())?;
    std::fs::write(dest, data).map_err(|e| e.to_string())
}

/// Exports a group to a new password-protected KDBX file (KeeShare).
pub fn share_group(group_path: &str, output_path: &str, password: &str) -> Result<(), String> {
    // find group
    let guard = cell().lock().unwrap();
    let h = guard.as_ref().ok_or("No database open")?;
    let src_group = h.db.root.group_by_path(&group_path.split('/').collect::<Vec<_>>())
        .ok_or("Group not found")?
        .clone();
    drop(guard);

    let config = keepass::config::DatabaseConfig::default();
    let mut db = keepass::db::Database::new(config);
    db.root.groups.push(src_group);
    db.root.name = "Root".into();

    let mut file = std::fs::File::create(output_path).map_err(|e| e.to_string())?;
    db.save(&mut file, keepass::DatabaseKey::new().with_password(password))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Writes the editable fields of `info` into the entry and saves.
pub fn update_entry(uuid: &str, info: EntryInfo) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    entry.fields.insert("Title".into(), keepass::db::Value::Unprotected(info.title.clone()));
    entry.fields.insert("UserName".into(), keepass::db::Value::Unprotected(info.username.clone()));
    entry.fields.insert("Password".into(), keepass::db::Value::Protected(info.password.clone().into()));
    if info.url.is_empty() {
        entry.fields.remove("URL");
    } else {
        entry.fields.insert("URL".into(), keepass::db::Value::Unprotected(info.url.clone()));
    }
    if info.notes.is_empty() {
        entry.fields.remove("Notes");
    } else {
        entry.fields.insert("Notes".into(), keepass::db::Value::Unprotected(info.notes.clone()));
    }
    if info.otp.is_empty() {
        entry.fields.remove("otp");
    } else {
        entry.fields.insert("otp".into(), keepass::db::Value::Unprotected(info.otp.clone()));
    }
    save_handle(h)
}

/// Marks or unmarks an entry as expired. Enabling the flag without a stored
/// expiry date sets one 30 days from now, matching KeePassXC's default.
pub fn set_entry_expired(uuid: &str, expired: bool) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    entry.times.expires = expired;
    if expired && entry.times.get_expiry().is_none() {
        entry
            .times
            .set_expiry(chrono::Local::now().naive_local() + chrono::Duration::days(30));
    }
    save_handle(h)
}

/// Adds or removes a tag on an entry.
pub fn set_entry_tag(uuid: &str, tag: &str, enabled: bool) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    entry.tags.retain(|existing| !existing.eq_ignore_ascii_case(tag));
    if enabled {
        entry.tags.push(tag.to_string());
    }
    save_handle(h)
}

/// Duplicates an entry in its current group with a new UUID.
pub fn clone_entry(uuid: &str) -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let (source, group_path) = {
        fn find<'a>(
            g: &'a keepass::db::Group,
            uuid: &str,
            prefix: &str,
        ) -> Option<(&'a keepass::db::Entry, String)> {
            for entry in &g.entries {
                if entry.uuid.to_string() == uuid {
                    return Some((entry, prefix.to_string()));
                }
            }
            for child in &g.groups {
                let path = if prefix.is_empty() {
                    child.name.clone()
                } else {
                    format!("{prefix}/{}", child.name)
                };
                if let Some(found) = find(child, uuid, &path) {
                    return Some(found);
                }
            }
            None
        }
        find(&h.db.root, uuid, "").ok_or("Entry not found")?
    };
    let mut copy = source.clone();
    copy.uuid = uuid::Uuid::new_v4();
    copy.times = keepass::db::Times::new();
    let title = copy.get_title().unwrap_or("").to_string();
    copy.fields.insert(
        "Title".into(),
        keepass::db::Value::Unprotected(format!("{title} (copy)")),
    );
    let new_uuid = copy.uuid.to_string();
    let target = if group_path.is_empty() {
        &mut h.db.root
    } else {
        h.db.root
            .group_by_path_mut(&group_path.split('/').collect::<Vec<_>>())
            .ok_or("Group not found")?
    };
    target.entries.push(copy);
    save_handle(h)?;
    Ok(new_uuid)
}

/// Attaches a new custom icon to an entry (used for downloaded favicons).
pub fn set_entry_custom_icon(uuid: &str, data: Vec<u8>) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let icon_uuid = uuid::Uuid::new_v4();
    h.db.meta.custom_icons.icons.push(keepass::db::Icon {
        uuid: icon_uuid,
        data,
    });
    let entry = find_entry_mut(&mut h.db.root, uuid).ok_or("Entry not found")?;
    entry.custom_icon_uuid = Some(icon_uuid);
    set_custom_data(entry, "KPGTK_ICON", None);
    save_handle(h)
}

/// Attaches downloaded favicons to several entries, saving the database once.
pub fn set_entry_custom_icons(items: &[(String, Vec<u8>)]) -> Result<usize, String> {
    if items.is_empty() {
        return Ok(0);
    }
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let mut updated = 0usize;
    for (uuid, data) in items {
        let icon_uuid = uuid::Uuid::new_v4();
        h.db.meta.custom_icons.icons.push(keepass::db::Icon {
            uuid: icon_uuid,
            data: data.clone(),
        });
        if let Some(entry) = find_entry_mut(&mut h.db.root, uuid) {
            entry.custom_icon_uuid = Some(icon_uuid);
            set_custom_data(entry, "KPGTK_ICON", None);
            updated += 1;
        }
    }
    save_handle(h)?;
    Ok(updated)
}

/// Renames a group given its full path. Returns the new path.
pub fn rename_group(path: &str, new_name: &str) -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(crate::i18n::tr("The group name cannot be empty").into());
    }
    if new_name.contains('/') {
        return Err(crate::i18n::tr("The group name cannot contain '/'").into());
    }
    let parent_path = path.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
    let old_name = path.rsplit('/').next().unwrap_or(path);
    if new_name == old_name {
        return Ok(path.to_string());
    }
    let parent = if parent_path.is_empty() {
        &mut h.db.root
    } else {
        h.db.root
            .group_by_path_mut(&parent_path.split('/').collect::<Vec<_>>())
            .ok_or("Parent group not found")?
    };
    if parent
        .groups
        .iter()
        .any(|group| group.name != old_name && group.name.eq_ignore_ascii_case(new_name))
    {
        return Err(crate::i18n::tr("A group with that name already exists").into());
    }
    let group = parent
        .groups
        .iter_mut()
        .find(|group| group.name == old_name)
        .ok_or("Group not found")?;
    group.name = new_name.to_string();
    save_handle(h)?;
    Ok(if parent_path.is_empty() {
        new_name.to_string()
    } else {
        format!("{parent_path}/{new_name}")
    })
}


/// Deletes a group (and everything inside it) given its full path.
pub fn delete_group(path: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let parent_path = path.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or(path);
    let parent = if parent_path.is_empty() {
        &mut h.db.root
    } else {
        h.db.root
            .group_by_path_mut(&parent_path.split('/').collect::<Vec<_>>())
            .ok_or("Parent group not found")?
    };
    let index = parent
        .groups
        .iter()
        .position(|group| group.name == name)
        .ok_or("Group not found")?;
    parent.groups.remove(index);
    save_handle(h)
}

/// Replaces the identifiers of a group and everything inside it. Used when a
/// group is copied so the copy is a distinct KeePass object.
fn regenerate_group_ids(group: &mut keepass::db::Group) {
    group.uuid = uuid::Uuid::new_v4();
    group.times = keepass::db::Times::new();
    for entry in &mut group.entries {
        entry.uuid = uuid::Uuid::new_v4();
        entry.times = keepass::db::Times::new();
        entry.history = None;
    }
    for child in &mut group.groups {
        regenerate_group_ids(child);
    }
}

/// Picks a name that does not clash with an existing child of `parent`.
fn unique_group_name(parent: &keepass::db::Group, name: &str) -> String {
    let exists = |candidate: &str| {
        parent
            .groups
            .iter()
            .any(|group| group.name.eq_ignore_ascii_case(candidate))
    };
    if !exists(name) {
        return name.to_string();
    }
    let copy = format!("{name} (copy)");
    if !exists(&copy) {
        return copy;
    }
    let mut index = 2;
    loop {
        let candidate = format!("{name} ({index})");
        if !exists(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// Removes the group at `path` from the tree, returning it.
fn take_group_by_path(
    group: &mut keepass::db::Group,
    path: &[&str],
) -> Option<keepass::db::Group> {
    if path.is_empty() {
        return None;
    }
    if path.len() == 1 {
        let index = group.groups.iter().position(|child| child.name == path[0])?;
        return Some(group.groups.remove(index));
    }
    let parent = group
        .groups
        .iter_mut()
        .find(|child| child.name == path[0])?;
    take_group_by_path(parent, &path[1..])
}

fn group_path_in_tree(
    group: &keepass::db::Group,
    uuid: uuid::Uuid,
    prefix: &str,
) -> Option<String> {
    if group.uuid == uuid {
        return Some(prefix.to_string());
    }
    for child in &group.groups {
        let path = if prefix.is_empty() {
            child.name.clone()
        } else {
            format!("{prefix}/{}", child.name)
        };
        if let Some(found) = group_path_in_tree(child, uuid, &path) {
            return Some(found);
        }
    }
    None
}

/// Copies whole groups (including their contents) into another group.
///
/// Copying a group into itself or one of its descendants is rejected, since
/// that would create an endless tree.
pub fn copy_groups(paths: &[String], target_group: &str) -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let target_parts: Vec<&str> = if target_group.is_empty() {
        Vec::new()
    } else {
        target_group.split('/').collect()
    };
    if h.db.root.group_by_path(&target_parts).is_none() {
        return Err("Group not found".into());
    }
    for path in paths {
        if target_group == path || target_group.starts_with(&format!("{path}/")) {
            return Err(crate::i18n::tr("It is not possible to copy a group into itself").into());
        }
    }

    let mut copies = Vec::new();
    for path in paths {
        let parts: Vec<&str> = path.split('/').collect();
        if let Some(group) = h.db.root.group_by_path(&parts) {
            let mut copy = group.clone();
            regenerate_group_ids(&mut copy);
            copies.push(copy);
        }
    }
    if copies.is_empty() {
        return Err("Group not found".into());
    }
    let count = copies.len();
    {
        let target = h
            .db
            .root
            .group_by_path_mut(&target_parts)
            .ok_or("Group not found")?;
        for mut copy in copies {
            copy.name = unique_group_name(target, &copy.name);
            target.groups.push(copy);
        }
    }
    save_handle(h)?;
    Ok(count)
}

/// Moves whole groups (including their contents) into another group.
pub fn move_groups_to_group(paths: &[String], target_group: &str) -> Result<usize, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let target_parts: Vec<&str> = if target_group.is_empty() {
        Vec::new()
    } else {
        target_group.split('/').collect()
    };
    if h.db.root.group_by_path(&target_parts).is_none() {
        return Err("Group not found".into());
    }
    for path in paths {
        if target_group == path || target_group.starts_with(&format!("{path}/")) {
            return Err(crate::i18n::tr("It is not possible to move a group within itself").into());
        }
    }

    let mut moved = Vec::new();
    for path in paths {
        let parts: Vec<&str> = path.split('/').collect();
        if let Some(group) = take_group_by_path(&mut h.db.root, &parts) {
            moved.push(group);
        }
    }
    if moved.is_empty() {
        return Err("Group not found".into());
    }
    let count = moved.len();
    {
        let target = h
            .db
            .root
            .group_by_path_mut(&target_parts)
            .ok_or("Group not found")?;
        for mut group in moved {
            group.name = unique_group_name(target, &group.name);
            target.groups.push(group);
        }
    }
    save_handle(h)?;
    Ok(count)
}

/// Deletes whole groups (and everything inside them).
///
/// Like [`delete_entries`], the groups are moved to the database recycle bin
/// when it is enabled; deleting something that already lives in the recycle
/// bin removes it permanently.
pub fn delete_groups(paths: &[String]) -> Result<DeleteResult, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;

    let mut use_trash = h.db.meta.recyclebin_enabled.unwrap_or(true);
    let mut trash_uuid = None;
    if use_trash {
        trash_uuid = h
            .db
            .meta
            .recyclebin_uuid
            .filter(|uuid| h.db.root.group_by_uuid(*uuid).is_some());
        if trash_uuid.is_none() {
            trash_uuid = find_group_uuid_by_names(&h.db.root, &["Lixeira", "Recycle Bin"]);
        }
        if trash_uuid.is_none() {
            h.db.root.groups.push(keepass::db::Group::new("Recycle Bin"));
            trash_uuid = h.db.root.groups.last().map(|group| group.uuid);
            h.db.meta.recyclebin_uuid = trash_uuid;
            h.db.meta.recyclebin_enabled = Some(true);
        }
    }

    let trash_path = trash_uuid.and_then(|uuid| group_path_in_tree(&h.db.root, uuid, ""));
    // Deleting the recycle bin itself (or one of its ancestors) has to be
    // permanent, otherwise the bin would be moved into itself.
    if use_trash {
        if let Some(trash_path) = &trash_path {
            if paths
                .iter()
                .any(|path| path == trash_path || trash_path.starts_with(&format!("{path}/")))
            {
                use_trash = false;
            }
        }
    }

    let mut moved = Vec::new();
    let mut deleted = 0usize;
    for path in paths {
        let parts: Vec<&str> = path.split('/').collect();
        let Some(group) = take_group_by_path(&mut h.db.root, &parts) else {
            continue;
        };
        let inside_trash = trash_path
            .as_deref()
            .map(|trash| path == trash || path.starts_with(&format!("{trash}/")))
            .unwrap_or(false);
        if use_trash && !inside_trash {
            moved.push(group);
        } else {
            deleted += 1;
        }
    }
    if moved.is_empty() && deleted == 0 {
        return Err("Group not found".into());
    }
    let count = moved.len() + deleted;
    if !moved.is_empty() {
        let uuid = trash_uuid.ok_or("Recycle bin not found")?;
        let trash = h
            .db
            .root
            .group_by_uuid_mut(uuid)
            .ok_or("Recycle bin not found")?;
        for mut group in moved {
            group.name = unique_group_name(trash, &group.name);
            trash.groups.push(group);
        }
    }
    if use_trash {
        h.db.meta.recyclebin_uuid = trash_uuid;
        h.db.meta.recyclebin_enabled = Some(true);
    }

    save_handle(h)?;
    Ok(DeleteResult {
        count,
        to_trash: use_trash && deleted == 0,
    })
}

/// Human-readable summary of groups, entries and recycle-bin contents.
pub fn stats() -> String {
    let guard = cell().lock().unwrap();
    let Some(h) = guard.as_ref() else { return "No database open".into(); };
    let mut groups = 0usize;
    let mut entries = 0usize;
    fn walk(g: &keepass::db::Group, groups: &mut usize, entries: &mut usize) {
        *groups += 1;
        *entries += g.entries.len();
        for c in &g.groups { walk(c, groups, entries); }
    }
    walk(&h.db.root, &mut groups, &mut entries);
    format!("Groups: {}\nEntries: {}", groups, entries)
}

// ---------------------------------------------------------------------------
// Database reports (statistics, health check, passkeys, browser)
// ---------------------------------------------------------------------------

/// One entry row in the reports window.
#[derive(Clone, Default)]
pub struct ReportEntry {
    pub uuid: String,
    pub title: String,
    /// Group path, or "Root" for entries directly in the root group.
    pub path: String,
    pub username: String,
    pub url: String,
    pub relying_party: String,
    pub icon_id: Option<usize>,
    pub expired: bool,
    /// Entry carries a passkey credential.
    pub passkey: bool,
    /// Entry carries explicit browser access settings.
    pub browser_settings: bool,
    /// Negative for problematic passwords, mirroring KeePassXC's score.
    pub score: i64,
    pub reasons: Vec<String>,
}

/// Summary shown by the Statistics report page.
#[derive(Clone, Default)]
pub struct DatabaseReport {
    pub name: String,
    pub description: String,
    pub location: String,
    pub created: String,
    pub last_saved: String,
    pub unsaved_changes: bool,
    pub groups: usize,
    pub entries: usize,
    pub expired: usize,
    pub unique_passwords: usize,
    pub non_unique_passwords: usize,
    pub max_reuse: usize,
    pub short_passwords: usize,
    pub weak_passwords: usize,
    pub excluded: usize,
    pub average_length: usize,
}

fn report_time(time: &chrono::NaiveDateTime) -> String {
    time.format("%d/%m/%Y %H:%M").to_string()
}

/// True when the password is weak by the same rule the health report uses.
pub fn password_is_weak(password: &str) -> bool {
    !password.is_empty() && password_entropy(password) < 50.0
}

/// Rough entropy estimate used for the health report.
fn password_entropy(password: &str) -> f64 {
    if password.is_empty() {
        return 0.0;
    }
    let mut alphabet = 0usize;
    if password.chars().any(|c| c.is_ascii_lowercase()) {
        alphabet += 26;
    }
    if password.chars().any(|c| c.is_ascii_uppercase()) {
        alphabet += 26;
    }
    if password.chars().any(|c| c.is_ascii_digit()) {
        alphabet += 10;
    }
    if password.chars().any(|c| !c.is_ascii_alphanumeric()) {
        alphabet += 33;
    }
    let alphabet = alphabet.max(2) as f64;
    password.chars().count() as f64 * alphabet.log2()
}

const COMMON_PASSWORDS: &[&str] = &[
    "123456", "12345678", "123456789", "password", "senha", "senha123", "qwerty", "abc123",
    "111111", "000000", "admin", "letmein", "iloveyou", "123123", "654321", "1q2w3e4r",
    "password1", "mudar123", "trocar123",
];

fn collect_report_entries(h: &DbHandle) -> Vec<(ReportEntry, String)> {
    fn walk(
        group: &keepass::db::Group,
        path: &str,
        out: &mut Vec<(ReportEntry, String)>,
    ) {
        for entry in &group.entries {
            let expired = entry.times.expires
                && entry
                    .times
                    .get_expiry()
                    .map(|time| *time < chrono::Local::now().naive_local())
                    .unwrap_or(false);
            out.push((
                ReportEntry {
                    uuid: entry.uuid.to_string(),
                    title: entry.get_title().unwrap_or("").to_string(),
                    path: if path.is_empty() {
                        crate::i18n::tr("Root").to_string()
                    } else {
                        path.to_string()
                    },
                    username: entry.get_username().unwrap_or("").to_string(),
                    url: entry.get_url().unwrap_or("").to_string(),
                    relying_party: entry
                        .get("KPEX_PASSKEY_RELYING_PARTY")
                        .unwrap_or("")
                        .to_string(),
                    icon_id: entry.icon_id,
                    expired,
                    passkey: is_passkey_entry(entry),
                    browser_settings: entry
                        .custom_data
                        .items
                        .keys()
                        .any(|key| key.starts_with("KPXC_BROWSER_")),
                    score: 0,
                    reasons: Vec::new(),
                },
                entry.get_password().unwrap_or("").to_string(),
            ));
        }
        for child in &group.groups {
            let next = if path.is_empty() {
                child.name.clone()
            } else {
                format!("{path}/{}", child.name)
            };
            walk(child, &next, out);
        }
    }
    let mut out = Vec::new();
    walk(&h.db.root, "", &mut out);
    out
}

/// Statistics and per-entry report rows for the open database.
pub fn reports() -> Option<(DatabaseReport, Vec<ReportEntry>)> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref()?;
    let items = collect_report_entries(h);

    let mut reuse: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (_, password) in &items {
        if !password.is_empty() {
            *reuse.entry(password.clone()).or_default() += 1;
        }
    }

    let mut report = DatabaseReport {
        name: h.db.meta.database_name.clone().unwrap_or_default(),
        description: h.db.meta.database_description.clone().unwrap_or_default(),
        location: h.path.display().to_string(),
        created: h
            .db
            .root
            .times
            .get_creation()
            .map(report_time)
            .unwrap_or_default(),
        last_saved: std::fs::metadata(&h.path)
            .and_then(|meta| meta.modified())
            .map(|time| {
                let time: chrono::DateTime<chrono::Local> = time.into();
                time.format("%d/%m/%Y %H:%M").to_string()
            })
            .unwrap_or_default(),
        ..Default::default()
    };

    fn count_groups(group: &keepass::db::Group) -> usize {
        1 + group.groups.iter().map(count_groups).sum::<usize>()
    }
    report.groups = count_groups(&h.db.root);
    report.entries = items.len();

    let mut rows = Vec::with_capacity(items.len());
    let mut total_length = 0usize;
    for (mut row, password) in items {
        let uses = if password.is_empty() {
            0
        } else {
            reuse.get(&password).copied().unwrap_or(0)
        };
        if password.is_empty() {
            row.reasons.push(crate::i18n::tr("No password defined").to_string());
            row.score -= 100;
        } else {
            total_length += password.chars().count();
            let entropy = password_entropy(&password);
            let length = password.chars().count();
            if entropy < 30.0 {
                row.reasons.push(crate::i18n::tr("Password too weak").to_string());
                row.score -= 400;
            } else if entropy < 50.0 {
                row.reasons.push(crate::i18n::tr("Weak password").to_string());
                row.score -= 200;
            } else if entropy < 64.0 {
                row.reasons.push(crate::i18n::tr("Medium password").to_string());
                row.score -= 100;
            }
            if length < 8 {
                report.short_passwords += 1;
            }
            if entropy < 50.0 {
                report.weak_passwords += 1;
            }
            if COMMON_PASSWORDS
                .iter()
                .any(|common| common.eq_ignore_ascii_case(&password))
            {
                row.reasons.push(crate::i18n::tr("Common password").to_string());
                row.score -= 300;
            }
            if uses > 1 {
                row.reasons.push(crate::i18n::tr_fmt("Password has been used {} times", &[uses.to_string()]));
                row.score -= (uses - 1) as i64 * 15;
            }
            if uses == 1 {
                report.unique_passwords += 1;
            } else {
                report.non_unique_passwords += 1;
                report.max_reuse = report.max_reuse.max(uses);
            }
        }
        if row.expired {
            report.expired += 1;
        }
        if h
            .db
            .meta
            .recyclebin_enabled
            .unwrap_or(true)
            && (row.path == "Recycle Bin" || row.path == "Lixeira")
        {
            // Keep the count consistent with KeePassXC, which hides the bin.
            report.entries = report.entries.saturating_sub(1);
        }
        rows.push(row);
    }

    let listed = rows.iter().filter(|row| !row.reasons.is_empty()).count();
    report.excluded = count_excluded(&h.db.root);
    report.average_length = if listed > 0 {
        (total_length as f64 / listed as f64).round() as usize
    } else {
        0
    };
    Some((report, rows))
}

fn count_excluded(group: &keepass::db::Group) -> usize {
    let own = group
        .entries
        .iter()
        .filter(|entry| entry.quality_check == Some(false))
        .count();
    own + group.groups.iter().map(count_excluded).sum::<usize>()
}

// ---------------------------------------------------------------------------
// Secret Service storage
//
// Secrets are stored as regular KeePass entries inside a dedicated top-level
// group. Each entry keeps its label in "Title", the attributes as JSON in
// custom data and the raw secret (base64) in protected custom data.
// ---------------------------------------------------------------------------

pub const SECRET_GROUP: &str = "Secret Service";
const CD_ATTRIBUTES: &str = "secret:attributes";
const CD_VALUE: &str = "secret:value";
const CD_CONTENT_TYPE: &str = "secret:content_type";

#[derive(Clone)]
pub struct SecretInfo {
    pub path: String,
    pub uuid: String,
    pub label: String,
    pub attributes: std::collections::BTreeMap<String, String>,
    pub content_type: String,
    pub value: Vec<u8>,
}

fn secret_path(uuid: &str) -> String {
    // D-Bus object path elements may only contain [A-Za-z0-9_] and must not
    // start with a digit. A raw UUID hex can start with one, which made
    // CreateItem return an invalid object path.
    let mut id = uuid.replace('-', "_");
    if id.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
        id.insert(0, 'i');
    }
    format!("/org/freedesktop/secrets/collection/default/{}", id)
}

fn cd_text(entry: &keepass::db::Entry, key: &str) -> Option<String> {
    let item = entry.custom_data.items.get(key)?;
    let value = item.value.as_ref()?;
    Some(match value {
        keepass::db::Value::Bytes(b) => String::from_utf8_lossy(b).to_string(),
        keepass::db::Value::Unprotected(s) => s.clone(),
        keepass::db::Value::Protected(p) => String::from_utf8_lossy(p.unsecure()).to_string(),
    })
}

fn cd_set_text(entry: &mut keepass::db::Entry, key: &str, value: &str) {
    entry.custom_data.items.insert(
        key.into(),
        keepass::db::CustomDataItem {
            value: Some(keepass::db::Value::Unprotected(value.to_string())),
            last_modification_time: None,
        },
    );
}

fn cd_set_protected(entry: &mut keepass::db::Entry, key: &str, value: &str) {
    entry.custom_data.items.insert(
        key.into(),
        keepass::db::CustomDataItem {
            value: Some(keepass::db::Value::Protected(value.to_string().into())),
            last_modification_time: None,
        },
    );
}

fn parse_attributes(entry: &keepass::db::Entry) -> std::collections::BTreeMap<String, String> {
    cd_text(entry, CD_ATTRIBUTES)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn secret_info_from_entry(entry: &keepass::db::Entry) -> SecretInfo {
    let uuid = entry.uuid.to_string();
    SecretInfo {
        path: secret_path(&uuid),
        uuid,
        label: entry.get_title().unwrap_or("").to_string(),
        attributes: parse_attributes(entry),
        content_type: cd_text(entry, CD_CONTENT_TYPE)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "text/plain".into()),
        value: cd_text(entry, CD_VALUE)
            .and_then(|s| base64::decode(s).ok())
            .unwrap_or_default(),
    }
}

fn secret_entries(h: &DbHandle) -> Vec<SecretInfo> {
    h.db.root
        .groups
        .iter()
        .find(|g| g.name == SECRET_GROUP)
        .map(|g| g.entries.iter().map(secret_info_from_entry).collect())
        .unwrap_or_default()
}

fn secret_group_mut(h: &mut DbHandle) -> &mut keepass::db::Group {
    if let Some(pos) = h.db.root.groups.iter().position(|g| g.name == SECRET_GROUP) {
        &mut h.db.root.groups[pos]
    } else {
        h.db.root.groups.push(keepass::db::Group::new(SECRET_GROUP));
        let len = h.db.root.groups.len();
        &mut h.db.root.groups[len - 1]
    }
}

fn secret_find_mut<'a>(
    group: &'a mut keepass::db::Group,
    path: &str,
) -> Option<&'a mut keepass::db::Entry> {
    group
        .entries
        .iter_mut()
        .find(|e| secret_path(&e.uuid.to_string()) == path)
}

/// Lists Secret Service items matching every attribute in `filter`.
pub fn secret_list(
    filter: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<SecretInfo>, String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref().ok_or("No database open")?;
    Ok(secret_entries(h)
        .into_iter()
        .filter(|item| filter.iter().all(|(k, v)| item.attributes.get(k) == Some(v)))
        .collect())
}

/// Reads one Secret Service item by its `path`.
pub fn secret_get(path: &str) -> Result<SecretInfo, String> {
    let guard = cell().lock().unwrap();
    let h = guard.as_ref().ok_or("No database open")?;
    secret_entries(h)
        .into_iter()
        .find(|item| item.path == path)
        .ok_or_else(|| "Item not found".to_string())
}

/// Stores a Secret Service item, replacing the entry with identical
/// attributes when `replace` is true. Returns the item path.
pub fn secret_store(
    label: &str,
    attributes: &std::collections::BTreeMap<String, String>,
    value: &[u8],
    content_type: &str,
    replace: bool,
) -> Result<String, String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let value_b64 = base64::encode(value);
    let attrs_json = serde_json::to_string(attributes).map_err(|e| e.to_string())?;
    let group = secret_group_mut(h);

    if replace {
        if let Some(entry) = group
            .entries
            .iter_mut()
            .find(|e| parse_attributes(e) == *attributes)
        {
            entry
                .fields
                .insert("Title".into(), keepass::db::Value::Unprotected(label.to_string()));
            cd_set_text(entry, CD_ATTRIBUTES, &attrs_json);
            cd_set_protected(entry, CD_VALUE, &value_b64);
            cd_set_text(entry, CD_CONTENT_TYPE, content_type);
            let path = secret_path(&entry.uuid.to_string());
            save_handle(h)?;
            return Ok(path);
        }
    }

    let mut entry = keepass::db::Entry::new();
    entry
        .fields
        .insert("Title".into(), keepass::db::Value::Unprotected(label.to_string()));
    cd_set_text(&mut entry, CD_ATTRIBUTES, &attrs_json);
    cd_set_protected(&mut entry, CD_VALUE, &value_b64);
    cd_set_text(&mut entry, CD_CONTENT_TYPE, content_type);
    let path = secret_path(&entry.uuid.to_string());
    group.entries.push(entry);
    if let Err(error) = save_handle(h) {
        if let Some(g) = h
            .db
            .root
            .groups
            .iter_mut()
            .find(|g| g.name == SECRET_GROUP)
        {
            g.entries.pop();
        }
        return Err(error);
    }
    Ok(path)
}

/// Updates the given fields of a Secret Service item.
pub fn secret_update(
    path: &str,
    label: Option<&str>,
    attributes: Option<&std::collections::BTreeMap<String, String>>,
    value: Option<&[u8]>,
    content_type: Option<&str>,
) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let group = secret_group_mut(h);
    let entry = secret_find_mut(group, path).ok_or("Item not found")?;
    if let Some(label) = label {
        entry
            .fields
            .insert("Title".into(), keepass::db::Value::Unprotected(label.to_string()));
    }
    if let Some(attributes) = attributes {
        let json = serde_json::to_string(attributes).map_err(|e| e.to_string())?;
        cd_set_text(entry, CD_ATTRIBUTES, &json);
    }
    if let Some(value) = value {
        cd_set_protected(entry, CD_VALUE, &base64::encode(value));
    }
    if let Some(content_type) = content_type {
        cd_set_text(entry, CD_CONTENT_TYPE, content_type);
    }
    save_handle(h)
}

/// Deletes a Secret Service item.
pub fn secret_delete(path: &str) -> Result<(), String> {
    let mut guard = cell().lock().unwrap();
    let h = guard.as_mut().ok_or("No database open")?;
    writable(h)?;
    let group = secret_group_mut(h);
    if let Some(pos) = group
        .entries
        .iter()
        .position(|e| secret_path(&e.uuid.to_string()) == path)
    {
        group.entries.remove(pos);
        save_handle(h)
    } else {
        Err("Item not found".into())
    }
}

/// Checks that a database is open and can serve Secret Service requests.
pub fn secret_has_collection() -> Result<(), String> {
    let guard = cell().lock().unwrap();
    if guard.is_some() {
        Ok(())
    } else {
        Err("No database open".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_app_managed_key, is_passkey_entry, normalize_rp_id, passkey_info, secret_path,
    };

    /// Builds an entry with the attributes KeePassXC 2.7.7+ writes.
    fn passkey_entry(legacy_credential_id: bool) -> keepass::db::Entry {
        let mut entry = keepass::db::Entry::new();
        let unprotected = |value: &str| keepass::db::Value::Unprotected(value.to_string());
        let protected = |value: &str| keepass::db::Value::Protected(value.to_string().into());
        entry
            .fields
            .insert("Title".into(), unprotected("Example (Passkey)"));
        entry
            .fields
            .insert("UserName".into(), unprotected("entry-user"));
        entry
            .fields
            .insert("URL".into(), unprotected("https://example.com"));
        if legacy_credential_id {
            // StrongBox layout: legacy credential ID name and KPXC username.
            entry.fields.insert(
                "KPEX_PASSKEY_GENERATED_USER_ID".into(),
                protected("legacy-credential"),
            );
            entry
                .fields
                .insert("KPXC_PASSKEY_USERNAME".into(), unprotected("strongbox-user"));
        } else {
            entry.fields.insert(
                "KPEX_PASSKEY_CREDENTIAL_ID".into(),
                protected("current-credential"),
            );
            entry
                .fields
                .insert("KPEX_PASSKEY_USERNAME".into(), unprotected("keepassxc-user"));
        }
        entry.fields.insert(
            "KPEX_PASSKEY_PRIVATE_KEY_PEM".into(),
            protected("-----BEGIN PRIVATE KEY-----"),
        );
        entry.fields.insert(
            "KPEX_PASSKEY_RELYING_PARTY".into(),
            unprotected("Example.COM"),
        );
        entry.fields.insert(
            "KPEX_PASSKEY_USER_HANDLE".into(),
            protected("dXNlci0x"),
        );
        entry.tags.push("Passkey".into());
        entry
    }

    /// StrongBox and pre-2.7.7 KeePassXC store the credential ID under
    /// `KPEX_PASSKEY_GENERATED_USER_ID` and the account under
    /// `KPXC_PASSKEY_USERNAME`. Reading only the modern names made those
    /// passkeys invisible to the browser extension.
    #[test]
    fn legacy_strongbox_passkey_layout_is_parsed() {
        let entry = passkey_entry(true);
        assert!(is_passkey_entry(&entry));
        let info = passkey_info(&entry).expect("legacy passkey must be readable");
        assert_eq!(info.credential_id, "legacy-credential");
        assert_eq!(info.username, "strongbox-user");
        assert_eq!(info.relying_party, "Example.COM");
        assert_eq!(info.user_handle, "dXNlci0x");
        assert!(info.has_user_handle);
        assert!(info.flag_be && info.flag_bs);
    }

    #[test]
    fn current_keepassxc_passkey_layout_is_parsed() {
        let entry = passkey_entry(false);
        let info = passkey_info(&entry).expect("current passkey must be readable");
        assert_eq!(info.credential_id, "current-credential");
        assert_eq!(info.username, "keepassxc-user");
    }

    /// Entries with a passkey attribute but no usable key pair still count as
    /// passkeys in the reports and must not panic the parser.
    #[test]
    fn incomplete_passkey_entries_are_detected_but_not_usable() {
        let mut entry = keepass::db::Entry::new();
        entry.fields.insert(
            "KPEX_PASSKEY_USERNAME".into(),
            keepass::db::Value::Unprotected("user".into()),
        );
        assert!(is_passkey_entry(&entry));
        assert!(passkey_info(&entry).is_none());

        let mut tagged = keepass::db::Entry::new();
        tagged.tags.push("passkey".into());
        assert!(is_passkey_entry(&tagged));
        assert!(passkey_info(&tagged).is_none());
    }

    #[test]
    fn relying_party_ids_are_compared_case_insensitively() {
        assert_eq!(normalize_rp_id("Example.COM."), "example.com");
        assert_eq!(normalize_rp_id(" example.com "), "example.com");
    }

    #[test]
    fn secret_path_is_a_valid_dbus_object_path() {
        for uuid in [
            "3737b99d-3d47-4d63-8b3e-8183683c06aa",
            "bd0dfc03-2ee4-43d3-bb20-0d7a8763a0f5",
        ] {
            let path = secret_path(uuid);
            let element = path.rsplit('/').next().unwrap();
            assert!(!element.as_bytes()[0].is_ascii_digit(), "{path}");
            assert!(
                element
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "{path}"
            );
            assert!(path.starts_with("/org/freedesktop/secrets/collection/default/"));
        }
    }

    /// The editor's custom-field cleanup deletes every custom data key that is
    /// not app-managed. `KPGTK_ICON` is written by the same save, so losing it
    /// silently discarded the icon chosen in the picker.
    #[test]
    fn icon_and_attachments_are_app_managed_keys() {
        for key in [
            "KPGTK_ICON",
            "attachment:notes.txt",
            "KPXC_BROWSER_HIDE",
            "KPXC_BROWSER_ADDITIONAL_URLS",
        ] {
            assert!(is_app_managed_key(key), "{key} must survive a save");
        }
        for key in ["plugin.foo", "KPEX_PASSKEY_CREDENTIAL_ID", "KPGTK_ICON2"] {
            assert!(!is_app_managed_key(key), "{key} is user data");
        }
    }
}
