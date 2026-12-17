//! KeePassXC-Browser compatible protocol implementation.
//!
//! The browser extension talks to the `keepassgtk-proxy` native messaging host
//! (`src/bin/keepassgtk-proxy.rs`), which forwards each framed JSON message to
//! this module over a Unix socket. Requests carry an encrypted payload using the TweetNaCl `box`
//! primitive; replies are encrypted with the incremented nonce, exactly like
//! KeePassXC does. This keeps the upstream extension (autofill, save banner,
//! TOTP, password generator, ...) working without changes other than the
//! native messaging host name.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::core::{config, db};
use crate::crypto::sodium;

/// Protocol version reported to the extension.
///
/// 2.7.0 enables the password generator and TOTP. 2.7.7 advertises passkey
/// support, and 2.7.10 additionally lets the extension send its configured
/// default passkey group.
const PROTOCOL_VERSION: &str = "2.7.10";

/// Group used when the extension does not send an explicit group.
const DEFAULT_BROWSER_GROUP: &str = "KeepassGTK-Browser";

const E_UNKNOWN: u32 = 0;
const E_DATABASE_NOT_OPENED: u32 = 1;
const E_DATABASE_HASH_NOT_RECEIVED: u32 = 2;
const E_CLIENT_PUBLIC_KEY_NOT_RECEIVED: u32 = 3;
const E_CANNOT_DECRYPT: u32 = 4;
const E_ACTION_CANCELED: u32 = 6;
const E_PUBLIC_KEY_NOT_FOUND: u32 = 7;
const E_ASSOCIATION_FAILED: u32 = 8;
const E_ENCRYPTION_KEY_UNRECOGNIZED: u32 = 10;
const E_INCORRECT_ACTION: u32 = 12;
const E_NO_URL_PROVIDED: u32 = 14;
const E_NO_GROUPS_FOUND: u32 = 16;
const E_CANNOT_CREATE_NEW_GROUP: u32 = 17;
const E_NO_VALID_UUID: u32 = 18;

const ERROR_MESSAGES: &[(u32, &str)] = &[
    (E_UNKNOWN, "Unknown error"),
    (E_DATABASE_NOT_OPENED, "Database not opened"),
    (E_DATABASE_HASH_NOT_RECEIVED, "Database hash not available"),
    (E_CLIENT_PUBLIC_KEY_NOT_RECEIVED, "Client public key not received"),
    (E_CANNOT_DECRYPT, "Cannot decrypt message"),
    (E_ACTION_CANCELED, "Action canceled or denied"),
    (E_PUBLIC_KEY_NOT_FOUND, "Public key not found"),
    (E_ASSOCIATION_FAILED, "KeepassGTK association failed, try again"),
    (E_ENCRYPTION_KEY_UNRECOGNIZED, "Encryption key is not recognized"),
    (E_INCORRECT_ACTION, "Incorrect action"),
    (E_NO_URL_PROVIDED, "No URL provided"),
    (E_NO_GROUPS_FOUND, "No groups found"),
    (E_CANNOT_CREATE_NEW_GROUP, "Cannot create new group"),
    (E_NO_VALID_UUID, "No valid UUID provided"),
];

fn error_message(code: u32) -> &'static str {
    ERROR_MESSAGES
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .map(|(_, message)| *message)
        .unwrap_or("Unknown error")
}

fn error_reply(action: &str, code: u32, message: &str) -> Value {
    json!({
        "action": action,
        "error": message,
        "errorCode": code.to_string(),
    })
}

fn error(action: &str, code: u32) -> Value {
    error_reply(action, code, error_message(code))
}

#[derive(Clone)]
struct ClientSession {
    public_key: [u8; sodium::PUBLIC_KEY_BYTES],
    associated: bool,
}

struct BrowserState {
    host: Option<sodium::KeyPair>,
    clients: HashMap<String, ClientSession>,
}

fn state() -> &'static Mutex<BrowserState> {
    static STATE: OnceLock<Mutex<BrowserState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(BrowserState {
            host: None,
            clients: HashMap::new(),
        })
    })
}

fn host_keypair() -> Option<sodium::KeyPair> {
    let mut state = state().lock().unwrap();
    if state.host.is_none() {
        state.host = sodium::keypair();
    }
    state.host.clone()
}

fn get_client(client_id: &str) -> Option<ClientSession> {
    state().lock().unwrap().clients.get(client_id).cloned()
}

fn set_client(client_id: &str, public_key: [u8; sodium::PUBLIC_KEY_BYTES]) {
    state().lock().unwrap().clients.insert(
        client_id.to_string(),
        ClientSession {
            public_key,
            associated: false,
        },
    );
}

fn mark_associated(client_id: &str) {
    if let Some(client) = state().lock().unwrap().clients.get_mut(client_id) {
        client.associated = true;
    }
}

/// Forget every associated browser, forcing a new association next time.
pub fn disconnect_all_clients() {
    state().lock().unwrap().clients.clear();
}

// ---------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------

fn b64_encode(bytes: &[u8]) -> String {
    base64::encode(bytes)
}

fn b64_decode(text: &str) -> Option<Vec<u8>> {
    base64::decode(text).ok()
}

fn parse_nonce(text: &str) -> Option<[u8; sodium::NONCE_BYTES]> {
    let decoded = b64_decode(text)?;
    decoded.try_into().ok()
}

/// Increment a nonce the same way `sodium_increment` (and KeePassXC) does.
fn increment_nonce(nonce: &[u8; sodium::NONCE_BYTES]) -> [u8; sodium::NONCE_BYTES] {
    let mut result = *nonce;
    let mut carry = 1u16;
    for byte in result.iter_mut() {
        let sum = *byte as u16 + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }
    result
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Stable database identifier, derived from the root group UUID.
fn database_hash() -> Option<String> {
    let uuid = db::root_uuid()?;
    Some(hex(&Sha256::digest(uuid.as_bytes())))
}

// ---------------------------------------------------------------------------
// Association storage
// ---------------------------------------------------------------------------

/// Path of the browser association database
/// (`browser-associations.json`).
pub fn associations_path() -> PathBuf {
    config::config_dir().join("browser-associations.json")
}

fn load_associations() -> Map<String, Value> {
    let path = associations_path();
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Map::new();
    };
    serde_json::from_str::<Value>(&content)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn save_associations(associations: &Map<String, Value>) {
    let path = associations_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let Ok(text) = serde_json::to_string_pretty(associations) else {
        return;
    };
    if std::fs::write(&path, text).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn association_id(id_key: &str) -> String {
    let digest = Sha256::digest(id_key.as_bytes());
    format!("browser-{}", &hex(&digest[..6]))
}

fn store_association(db_hash: &str, id: &str, id_key: &str) {
    let mut associations = load_associations();
    let mut database = associations
        .get(db_hash)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    database.insert(id.to_string(), Value::String(id_key.to_string()));
    associations.insert(db_hash.to_string(), Value::Object(database));
    save_associations(&associations);
}

fn lookup_association(db_hash: &str, id: &str) -> Option<String> {
    load_associations()
        .get(db_hash)
        .and_then(Value::as_object)
        .and_then(|database| database.get(id))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn any_key_matches(db_hash: &str, body: &Value) -> bool {
    let Some(keys) = body.get("keys").and_then(Value::as_array) else {
        return false;
    };
    keys.iter().any(|entry| {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
        let key = entry.get("key").and_then(Value::as_str).unwrap_or("");
        !id.is_empty() && lookup_association(db_hash, id).as_deref() == Some(key)
    })
}

// ---------------------------------------------------------------------------
// Request/response envelope
// ---------------------------------------------------------------------------

struct DecodedRequest {
    body: Value,
    incremented_nonce: [u8; sodium::NONCE_BYTES],
}

fn decode_request(
    request: &Value,
    client_public_key: &[u8; sodium::PUBLIC_KEY_BYTES],
    host_secret: &[u8; sodium::SECRET_KEY_BYTES],
) -> Option<DecodedRequest> {
    let nonce = parse_nonce(request.get("nonce").and_then(Value::as_str)?)?;
    let ciphertext = b64_decode(request.get("message").and_then(Value::as_str)?)?;
    let plaintext = sodium::open(&ciphertext, &nonce, client_public_key, host_secret)?;
    let body = serde_json::from_slice::<Value>(&plaintext).ok()?;
    Some(DecodedRequest {
        body,
        incremented_nonce: increment_nonce(&nonce),
    })
}

fn respond(
    action: &str,
    decoded: &DecodedRequest,
    params: Value,
    client_public_key: &[u8; sodium::PUBLIC_KEY_BYTES],
    host_secret: &[u8; sodium::SECRET_KEY_BYTES],
) -> Value {
    let nonce_b64 = b64_encode(&decoded.incremented_nonce);
    let mut message = Map::new();
    message.insert("version".into(), Value::String(PROTOCOL_VERSION.into()));
    message.insert("success".into(), Value::String("true".into()));
    message.insert("nonce".into(), Value::String(nonce_b64.clone()));
    if let Value::Object(extra) = params {
        for (key, value) in extra {
            message.insert(key, value);
        }
    }

    let plaintext = Value::Object(message).to_string();
    let Some(ciphertext) = sodium::seal(
        plaintext.as_bytes(),
        &decoded.incremented_nonce,
        client_public_key,
        host_secret,
    ) else {
        return error(action, E_ENCRYPTION_KEY_UNRECOGNIZED);
    };

    json!({
        "action": action,
        "message": b64_encode(&ciphertext),
        "nonce": nonce_b64,
    })
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

fn change_public_keys(request: &Value) -> Value {
    let Some(public_key) = request
        .get("publicKey")
        .and_then(Value::as_str)
        .and_then(b64_decode)
        .and_then(|bytes| <[u8; sodium::PUBLIC_KEY_BYTES]>::try_from(bytes).ok())
    else {
        return error("change-public-keys", E_CLIENT_PUBLIC_KEY_NOT_RECEIVED);
    };
    let Some(nonce) = request.get("nonce").and_then(Value::as_str).and_then(parse_nonce) else {
        return error("change-public-keys", E_CLIENT_PUBLIC_KEY_NOT_RECEIVED);
    };
    let client_id = request
        .get("clientID")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(host) = host_keypair() else {
        return error_reply(
            "change-public-keys",
            E_ENCRYPTION_KEY_UNRECOGNIZED,
            "libsodium is not available; install libsodium23",
        );
    };

    set_client(&client_id, public_key);

    json!({
        "action": "change-public-keys",
        "version": PROTOCOL_VERSION,
        "success": "true",
        "nonce": b64_encode(&increment_nonce(&nonce)),
        "publicKey": b64_encode(&host.public),
    })
}

/// Main entry point used by the browser IPC server.
pub fn handle_request(request: &Value) -> Value {
    let action = request
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("");
    if action.is_empty() {
        return error("", E_INCORRECT_ACTION);
    }
    if action == "change-public-keys" {
        return change_public_keys(request);
    }
    if !config::load().browser_integration {
        return error_reply(
            action,
            E_ACTION_CANCELED,
            "Browser integration is disabled in KeepassGTK",
        );
    }
    if !sodium::available() {
        return error_reply(
            action,
            E_ENCRYPTION_KEY_UNRECOGNIZED,
            "libsodium is not available; install libsodium23",
        );
    }

    let client_id = request
        .get("clientID")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(client) = get_client(client_id) else {
        return error(action, E_CLIENT_PUBLIC_KEY_NOT_RECEIVED);
    };
    let Some(host) = host_keypair() else {
        return error(action, E_ENCRYPTION_KEY_UNRECOGNIZED);
    };
    let Some(decoded) = decode_request(request, &client.public_key, &host.secret) else {
        return error(action, E_CANNOT_DECRYPT);
    };

    if !db::is_open() && action != "request-autotype" {
        return error(action, E_DATABASE_NOT_OPENED);
    }
    let Some(db_hash) = database_hash() else {
        return error(action, E_DATABASE_HASH_NOT_RECEIVED);
    };

    let associated = |body: &Value| -> bool {
        if get_client(client_id).map(|client| client.associated).unwrap_or(false) {
            return true;
        }
        if any_key_matches(&db_hash, body) {
            mark_associated(client_id);
            return true;
        }
        false
    };

    let body = &decoded.body;
    let result = match action {
        "get-databasehash" => respond(
            action,
            &decoded,
            json!({ "hash": db_hash, "action": "hash" }),
            &client.public_key,
            &host.secret,
        ),
        "associate" => {
            let key = body.get("key").and_then(Value::as_str).unwrap_or("");
            if key.is_empty() || key != b64_encode(&client.public_key) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                let id_key = body
                    .get("idKey")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(key);
                let id = association_id(id_key);
                store_association(&db_hash, &id, id_key);
                mark_associated(client_id);
                respond(
                    action,
                    &decoded,
                    json!({ "hash": db_hash, "id": id }),
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        "test-associate" => {
            let id = body.get("id").and_then(Value::as_str).unwrap_or("");
            let key = body.get("key").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() || key.is_empty() || lookup_association(&db_hash, id).as_deref() != Some(key) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                mark_associated(client_id);
                respond(
                    action,
                    &decoded,
                    json!({ "hash": db_hash, "id": id }),
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        "get-logins" => {
            if !associated(body) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                let site_url = body.get("url").and_then(Value::as_str).unwrap_or("");
                if site_url.is_empty() {
                    error(action, E_NO_URL_PROVIDED)
                } else {
                    let entries = matching_entries(site_url);
                    respond(
                        action,
                        &decoded,
                        json!({
                            "count": entries.len(),
                            "entries": entries,
                            "hash": db_hash,
                            "id": body.get("id").cloned().unwrap_or(Value::String(String::new())),
                        }),
                        &client.public_key,
                        &host.secret,
                    )
                }
            }
        }
        "set-login" => {
            if !associated(body) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                match save_login(body) {
                    Ok(()) => respond(
                        action,
                        &decoded,
                        json!({
                            "count": Value::Null,
                            "entries": Value::Null,
                            "error": "success",
                            "hash": db_hash,
                        }),
                        &client.public_key,
                        &host.secret,
                    ),
                    Err(code) => error(action, code),
                }
            }
        }
        "generate-password" => {
            let length = config::load().password_length.clamp(8, 128);
            let password = crate::crypto::generate_password(length);
            respond(
                action,
                &decoded,
                json!({ "password": password }),
                &client.public_key,
                &host.secret,
            )
        }
        "get-totp" => {
            let uuid = body.get("uuid").and_then(Value::as_str).unwrap_or("");
            if uuid.is_empty() {
                error(action, E_NO_VALID_UUID)
            } else {
                let totp = db::totp_for_uuid(uuid).unwrap_or_default();
                respond(
                    action,
                    &decoded,
                    json!({ "totp": totp }),
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        "get-database-groups" => {
            let Some(tree) = db::group_tree() else {
                return error(action, E_NO_GROUPS_FOUND);
            };
            respond(
                action,
                &decoded,
                json!({ "groups": { "groups": [group_json(&tree)] } }),
                &client.public_key,
                &host.secret,
            )
        }
        "create-new-group" => {
            let group_name = body.get("groupName").and_then(Value::as_str).unwrap_or("");
            if group_name.trim().is_empty() {
                error(action, E_CANNOT_CREATE_NEW_GROUP)
            } else {
                match db::ensure_group_path(group_name) {
                    Ok(uuid) => {
                        let name = group_name.rsplit('/').next().unwrap_or(group_name);
                        respond(
                            action,
                            &decoded,
                            json!({ "name": name, "uuid": uuid }),
                            &client.public_key,
                            &host.secret,
                        )
                    }
                    Err(_) => error(action, E_CANNOT_CREATE_NEW_GROUP),
                }
            }
        }
        "lock-database" => {
            db::lock();
            respond(action, &decoded, json!({}), &client.public_key, &host.secret)
        }
        "delete-entry" => {
            let uuid = body.get("uuid").and_then(Value::as_str).unwrap_or("");
            if uuid.is_empty() {
                error(action, E_NO_VALID_UUID)
            } else {
                let ok = db::delete_entry(uuid).is_ok();
                respond(
                    action,
                    &decoded,
                    json!({ "success": if ok { "true" } else { "false" } }),
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        "request-autotype" => error_reply(
            action,
            E_ACTION_CANCELED,
            "Auto-Type from the browser is not supported yet",
        ),
        "passkeys-get" => {
            if !associated(body) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                passkeys_reply(
                    action,
                    &decoded,
                    body,
                    "passkeys-get",
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        "passkeys-register" => {
            if !associated(body) {
                error(action, E_ASSOCIATION_FAILED)
            } else {
                passkeys_reply(
                    action,
                    &decoded,
                    body,
                    "passkeys-register",
                    &client.public_key,
                    &host.secret,
                )
            }
        }
        _ => error(action, E_INCORRECT_ACTION),
    };

    result
}

fn passkeys_reply(
    action: &str,
    decoded: &DecodedRequest,
    body: &Value,
    request_action: &str,
    client_public_key: &[u8; sodium::PUBLIC_KEY_BYTES],
    host_secret: &[u8; sodium::SECRET_KEY_BYTES],
) -> Value {
    let options = body.get("publicKey").cloned().unwrap_or(Value::Null);
    if !options.is_object() {
        return respond(
            action,
            decoded,
            json!({ "response": { "errorCode": crate::passkeys::E_EMPTY_PUBLIC_KEY } }),
            client_public_key,
            host_secret,
        );
    }
    let origin = body.get("origin").and_then(Value::as_str).unwrap_or("");
    let result = if request_action == "passkeys-register" {
        let group = body
            .get("groupName")
            .and_then(Value::as_str)
            .unwrap_or("");
        crate::passkeys::register(&options, origin, group)
    } else {
        crate::passkeys::authenticate(&options, origin)
    };
    let response = match result {
        Ok(credential) => credential,
        Err(code) => json!({ "errorCode": code }),
    };
    respond(
        action,
        decoded,
        json!({ "response": response }),
        client_public_key,
        host_secret,
    )
}

fn group_json(node: &db::GroupNode) -> Value {
    json!({
        "name": node.name,
        "uuid": node.uuid,
        "children": node.children.iter().map(group_json).collect::<Vec<_>>(),
    })
}

fn matching_entries(site_url: &str) -> Vec<Value> {
    db::all_entries()
        .into_iter()
        .filter(|entry| url_matches(&entry.url, site_url))
        .map(|entry| {
            let mut json_entry = json!({
                "login": entry.username,
                "password": entry.password,
                "name": entry.title,
                "uuid": entry.uuid,
                "group": entry.group,
                "url": entry.url,
            });
            if let Some(totp) = db::totp_for_uuid(&entry.uuid) {
                json_entry["totp"] = Value::String(totp);
            }
            let fields = db::custom_fields(&entry.uuid);
            if !fields.is_empty() {
                json_entry["stringFields"] = Value::Array(
                    fields
                        .into_iter()
                        .map(|(key, value)| {
                            let mut object = Map::new();
                            object.insert(key, Value::String(value));
                            Value::Object(object)
                        })
                        .collect(),
                );
            }
            json_entry
        })
        .collect()
}

fn save_login(body: &Value) -> Result<(), u32> {
    let url = body.get("url").and_then(Value::as_str).unwrap_or("");
    if url.is_empty() {
        return Err(E_NO_URL_PROVIDED);
    }
    let login = body.get("login").and_then(Value::as_str).unwrap_or("");
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    let uuid = body.get("uuid").and_then(Value::as_str).unwrap_or("");

    if !uuid.is_empty() {
        let Some(mut existing) = db::entry_info_by_uuid(uuid) else {
            return Err(E_NO_VALID_UUID);
        };
        existing.username = login.to_string();
        existing.password = password.to_string();
        existing.url = url.to_string();
        db::update_entry(uuid, existing).map_err(|_| E_UNKNOWN)?;
        return Ok(());
    }

    let group_path = resolve_group(body).map_err(|_| E_UNKNOWN)?;
    let title = host_of(url)
        .map(|info| info.host)
        .unwrap_or_else(|| url.to_string());
    db::add_entry(
        db::EntryInfo {
            group: group_path.clone(),
            title,
            username: login.to_string(),
            password: password.to_string(),
            url: url.to_string(),
            notes: String::new(),
            otp: String::new(),
            autotype_sequence: None,
            expires: false,
            favorite: false,
            passkey: false,
            has_attachment: false,
            icon_id: None,
            icon_name: None,
            custom_icon_uuid: None,
            uuid: String::new(),
        },
        &group_path,
    )
    .map_err(|_| E_UNKNOWN)?;
    db::save().map_err(|_| E_UNKNOWN)?;
    Ok(())
}

fn resolve_group(body: &Value) -> Result<String, ()> {
    let group_uuid = body.get("groupUuid").and_then(Value::as_str).unwrap_or("");
    if !group_uuid.is_empty() {
        if let Some(path) = db::group_path_by_uuid(group_uuid) {
            return Ok(path);
        }
    }

    let group = body.get("group").and_then(Value::as_str).unwrap_or("");
    if !group.is_empty() && group != "Root" {
        if group.contains('/') {
            if let Some(uuid) = db::group_uuid_by_path(group) {
                if let Some(path) = db::group_path_by_uuid(&uuid) {
                    return Ok(path);
                }
            }
            let path = group.trim_matches('/').to_string();
            // Make sure the nested path really exists before adding an entry.
            db::ensure_group_path(&path).map_err(|_| ())?;
            return Ok(path);
        }
        if let Some(path) = db::find_group_path_by_name(group) {
            return Ok(path);
        }
        db::ensure_group_path(group).map_err(|_| ())?;
        return Ok(group.to_string());
    }

    let default = DEFAULT_BROWSER_GROUP.to_string();
    if db::group_uuid_by_path(&default).is_none() {
        db::ensure_group_path(&default).map_err(|_| ())?;
    }
    Ok(default)
}

// ---------------------------------------------------------------------------
// URL matching
// ---------------------------------------------------------------------------

struct HostInfo {
    host: String,
    port: Option<u16>,
    path: String,
}

fn host_of(url: &str) -> Option<HostInfo> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => (String::from("https"), url),
    };
    if scheme == "file" {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    // Drop credentials.
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }

    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let port = authority[end + 1..]
            .strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok());
        (host.to_ascii_lowercase(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if port.chars().all(|c| c.is_ascii_digit()) {
            (host.to_ascii_lowercase(), port.parse::<u16>().ok())
        } else {
            (authority.to_ascii_lowercase(), None)
        }
    } else {
        (authority.to_ascii_lowercase(), None)
    };

    let host = host.trim_end_matches('.').to_string();
    if host.is_empty() {
        return None;
    }
    let mut path = path.to_string();
    if path.is_empty() {
        path.push('/');
    }
    Some(HostInfo { host, port, path })
}

fn strip_www(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

fn valid_host(host: &str) -> bool {
    host == "localhost"
        || host.contains('.')
        || host.contains(':')
        || host.parse::<std::net::IpAddr>().is_ok()
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    // Simple anchored glob: `*` matches any run of characters.
    let pattern = pattern.to_ascii_lowercase();
    let text = text.to_ascii_lowercase();
    let pattern: Vec<char> = pattern.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while t < text_chars.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text_chars[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// True when an entry URL should be offered for a page URL.
pub fn url_matches(entry_url: &str, site_url: &str) -> bool {
    let entry_url = entry_url.trim();
    if entry_url.is_empty() {
        return false;
    }
    if entry_url.starts_with('"') && entry_url.ends_with('"') && entry_url.len() >= 2 {
        return &entry_url[1..entry_url.len() - 1] == site_url.trim();
    }
    if entry_url.chars().any(|c| matches!(c, '<' | '>' | '^' | '`' | '{' | '|' | '}')) {
        return false;
    }
    if site_url.starts_with("file://") {
        return entry_url == site_url;
    }

    if entry_url.contains('*') {
        let Some(entry) = host_of(entry_url) else { return false };
        let Some(site) = host_of(site_url) else { return false };
        let pattern = format!("{}{}", strip_www(&entry.host), entry.path);
        let text = format!("{}{}", strip_www(&site.host), site.path);
        return wildcard_match(&pattern, &text);
    }

    let Some(entry) = host_of(entry_url) else { return false };
    let Some(site) = host_of(site_url) else { return false };
    if entry.port.is_some() && entry.port != site.port {
        return false;
    }
    let entry_host = strip_www(&entry.host);
    let site_host = strip_www(&site.host);
    if !valid_host(entry_host) {
        return false;
    }
    if entry_host == site_host {
        return true;
    }
    // The page may live on a subdomain of the stored URL.
    site_host.ends_with(&format!(".{entry_host}"))
}

// ---------------------------------------------------------------------------
// Unix socket server
// ---------------------------------------------------------------------------

/// Path of the browser integration Unix socket.
pub fn socket_path() -> PathBuf {
    crate::core::ipc::runtime_dir().join("browser.sock")
}

fn handle_stream(mut stream: UnixStream) {
    // A browser that opens the socket but never sends (or that goes away
    // mid-write) must not pin a worker thread forever.
    let timeout = Some(std::time::Duration::from_secs(15));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let reader = match stream.try_clone() {
        Ok(reader) => reader,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let request = serde_json::from_str::<Value>(line.trim()).unwrap_or_else(|_| json!({}));
    let response = handle_request(&request);
    let mut out = response.to_string();
    out.push('\n');
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.flush();
}

fn set_socket_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Binds the browser socket without stealing it from a live server.
///
/// A crashed instance can leave the socket file behind; replacing it blindly
/// would orphan the socket of a running server.
fn bind_listener(path: &Path) -> Option<UnixListener> {
    if let Ok(listener) = UnixListener::bind(path) {
        return Some(listener);
    }
    if UnixStream::connect(path).is_ok() {
        return None;
    }
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path).ok()
}

/// Start the browser-protocol socket server in its own thread.
pub fn start_server() {
    thread::spawn(|| {
        let path = socket_path();
        let Some(dir) = path.parent() else { return };
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if builder.create(dir).is_err() {
            return;
        }
        let listener = match bind_listener(&path) {
            Some(listener) => listener,
            None => return,
        };
        set_socket_permissions(&path);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // Handle every request on its own thread: a passkey confirmation
            // dialog can keep one request waiting for up to two minutes and
            // must not block the extension's other tabs.
            thread::spawn(move || handle_stream(stream));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increments_nonce_like_libsodium() {
        let mut nonce = [0u8; sodium::NONCE_BYTES];
        nonce[0] = 255;
        let incremented = increment_nonce(&nonce);
        assert_eq!(incremented[0], 0);
        assert_eq!(incremented[1], 1);
        for byte in &incremented[2..] {
            assert_eq!(*byte, 0);
        }

        let mut nonce = [9u8; sodium::NONCE_BYTES];
        let incremented = increment_nonce(&nonce);
        assert_eq!(incremented[0], 10);
        assert_eq!(&incremented[1..], &nonce[1..]);
    }

    #[test]
    fn matches_subdomains_and_www() {
        assert!(url_matches("https://example.com", "https://login.example.com/"));
        assert!(url_matches("https://www.example.com", "https://example.com/"));
        assert!(url_matches("example.com", "https://example.com/login"));
        assert!(!url_matches("https://login.example.com", "https://example.com/"));
        assert!(!url_matches("https://evil.com", "https://example.com/"));
        assert!(!url_matches("https://example.com", "https://example.com.evil.com/"));
    }

    #[test]
    fn matches_wildcards() {
        assert!(url_matches("https://*.example.com", "https://a.example.com/"));
        assert!(url_matches("https://example.com/*", "https://example.com/account"));
        assert!(!url_matches("https://*.example.com", "https://example.com/"));
    }

    #[test]
    fn respects_ports() {
        assert!(url_matches("https://example.com:8443", "https://example.com:8443/x"));
        assert!(!url_matches("https://example.com:8443", "https://example.com/x"));
    }

    #[test]
    fn quoted_urls_are_exact() {
        assert!(url_matches("\"https://example.com/a\"", "https://example.com/a"));
        assert!(!url_matches("\"https://example.com/a\"", "https://example.com/b"));
    }

    // -----------------------------------------------------------------------
    // End-to-end protocol test against a temporary database
    // -----------------------------------------------------------------------

    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct TestClient {
        client_id: String,
        keys: sodium::KeyPair,
        host_public: [u8; sodium::PUBLIC_KEY_BYTES],
    }

    impl TestClient {
        /// Handshake exactly like `keepass.changePublicKeys` does.
        fn connect() -> Option<Self> {
            let keys = sodium::keypair()?;
            let nonce: [u8; sodium::NONCE_BYTES] =
                sodium::random_bytes(sodium::NONCE_BYTES)?.try_into().ok()?;
            let client_id = b64_encode(&sodium::random_bytes(24)?);
            let request = json!({
                "action": "change-public-keys",
                "publicKey": b64_encode(&keys.public),
                "nonce": b64_encode(&nonce),
                "clientID": client_id,
            });
            let response = handle_request(&request);
            let host_public = response
                .get("publicKey")
                .and_then(Value::as_str)
                .and_then(b64_decode)
                .and_then(|bytes| <[u8; sodium::PUBLIC_KEY_BYTES]>::try_from(bytes).ok())?;
            let expected = b64_encode(&increment_nonce(&nonce));
            if response.get("nonce").and_then(Value::as_str) != Some(expected.as_str()) {
                return None;
            }
            Some(Self {
                client_id,
                keys,
                host_public,
            })
        }

        fn request(&self, action: &str, body: Value) -> Option<(Value, [u8; sodium::NONCE_BYTES])> {
            let nonce: [u8; sodium::NONCE_BYTES] =
                sodium::random_bytes(sodium::NONCE_BYTES)?.try_into().ok()?;
            let mut payload = body;
            payload["action"] = Value::String(action.to_string());
            let ciphertext = sodium::seal(
                payload.to_string().as_bytes(),
                &nonce,
                &self.host_public,
                &self.keys.secret,
            )?;
            let request = json!({
                "action": action,
                "message": b64_encode(&ciphertext),
                "nonce": b64_encode(&nonce),
                "clientID": self.client_id,
            });
            Some((request, nonce))
        }

        /// Send an encrypted request and decrypt the encrypted reply.
        fn call(&self, action: &str, body: Value) -> Option<Value> {
            let (request, _) = self.request(action, body)?;
            let responded = handle_request(&request);
            let nonce = match responded.get("nonce").and_then(Value::as_str) {
                Some(value) => parse_nonce(value)?,
                None => {
                    eprintln!("unexpected reply: {responded}");
                    return None;
                }
            };
            let ciphertext = match responded.get("message").and_then(Value::as_str) {
                Some(value) => b64_decode(value)?,
                None => {
                    eprintln!("unexpected reply: {responded}");
                    return None;
                }
            };
            let plaintext =
                sodium::open(&ciphertext, &nonce, &self.host_public, &self.keys.secret)?;
            let parsed: Value = serde_json::from_slice(&plaintext).ok()?;
            assert_eq!(parsed.get("success").and_then(Value::as_str), Some("true"));
            assert_eq!(parsed.get("nonce").and_then(Value::as_str), responded.get("nonce")?.as_str());
            Some(parsed)
        }

        /// Send a request and return the plaintext error reply, if any.
        fn call_error(&self, action: &str, body: Value) -> Value {
            let (request, _) = self.request(action, body).expect("request");
            handle_request(&request)
        }
    }

    fn temporary_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "keepassgtk-browser-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::create_dir_all(dir.join("run")).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // SAFETY: this test is serialized with `ENV_LOCK`, so no other thread
        // observes the environment while it is being modified.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
            std::env::set_var("XDG_RUNTIME_DIR", dir.join("run"));
            std::env::set_var("HOME", dir.join("home"));
        }
        dir
    }

    #[test]
    fn full_browser_protocol_round_trip() {
        if !sodium::available() {
            return;
        }
        let _guard = ENV_LOCK.lock().unwrap();
        let home = temporary_home("protocol");

        db::create(home.join("test.kdbx"), "master-password".into()).expect("create database");
        db::ensure_group_path("Test").expect("create group");
        db::add_entry(
            db::EntryInfo {
                group: "Test".into(),
                title: "Example with OTP".into(),
                username: "alice".into(),
                password: "secret".into(),
                url: "https://example.com".into(),
                notes: String::new(),
                otp: "JBSWY3DPEHPK3PXP".into(),
                autotype_sequence: None,
                expires: false,
                favorite: false,
                passkey: false,
                has_attachment: false,
                icon_id: None,
                icon_name: None,
                custom_icon_uuid: None,
                uuid: String::new(),
            },
            "Test",
        )
        .expect("add entry");
        db::save().expect("save");

        let expected_hash = database_hash().expect("hash");
        let client = TestClient::connect().expect("handshake");

        let hash = client
            .call("get-databasehash", json!({ "connectedKeys": [] }))
            .expect("hash reply");
        assert_eq!(hash.get("hash").and_then(Value::as_str), Some(expected_hash.as_str()));

        // Before association, get-logins must be refused.
        let denied = client.call_error("get-logins", json!({ "url": "https://example.com" }));
        assert_eq!(denied.get("errorCode").and_then(Value::as_str), Some("8"));

        let id_key = b64_encode(&sodium::keypair().expect("id key").public);
        let association = client
            .call(
                "associate",
                json!({ "key": b64_encode(&client.keys.public), "idKey": id_key }),
            )
            .expect("associate reply");
        let id = association
            .get("id")
            .and_then(Value::as_str)
            .expect("association id")
            .to_string();
        assert_eq!(association.get("hash").and_then(Value::as_str), Some(expected_hash.as_str()));

        // A later session proves the association with id + key.
        let test_associate = client
            .call("test-associate", json!({ "id": id, "key": id_key }))
            .expect("test-associate reply");
        assert_eq!(test_associate.get("id").and_then(Value::as_str), Some(id.as_str()));

        let logins = client
            .call(
                "get-logins",
                json!({
                    "url": "https://example.com/login",
                    "id": id,
                    "keys": [ { "id": id, "key": id_key } ],
                }),
            )
            .expect("get-logins reply");
        let entries = logins.get("entries").and_then(Value::as_array).expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].get("login").and_then(Value::as_str), Some("alice"));
        assert!(entries[0].get("totp").and_then(Value::as_str).is_some());
        let uuid = entries[0]
            .get("uuid")
            .and_then(Value::as_str)
            .expect("uuid")
            .to_string();

        let totp = client
            .call("get-totp", json!({ "uuid": uuid }))
            .expect("totp reply");
        let code = totp.get("totp").and_then(Value::as_str).expect("totp");
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));

        let saved = client
            .call(
                "set-login",
                json!({
                    "url": "https://sub.example.com/login",
                    "login": "bob",
                    "password": "hunter2",
                    "group": "Web",
                    "groupUuid": "",
                }),
            )
            .expect("set-login reply");
        assert_eq!(saved.get("error").and_then(Value::as_str), Some("success"));

        let logins = client
            .call(
                "get-logins",
                json!({
                    "url": "https://sub.example.com/",
                    "keys": [ { "id": id, "key": id_key } ],
                }),
            )
            .expect("get-logins after save");
        let entries = logins.get("entries").and_then(Value::as_array).expect("entries");
        assert!(entries
            .iter()
            .any(|entry| entry.get("login").and_then(Value::as_str) == Some("bob")));

        let groups = client
            .call("get-database-groups", json!({}))
            .expect("groups reply");
        let root = groups
            .get("groups")
            .and_then(|value| value.get("groups"))
            .and_then(Value::as_array)
            .expect("group tree");
        assert_eq!(root.len(), 1);

        let created = client
            .call("create-new-group", json!({ "groupName": "Nested/Group" }))
            .expect("create group reply");
        assert_eq!(created.get("name").and_then(Value::as_str), Some("Group"));

        let password = client
            .call("generate-password", json!({ "requestID": "abcd1234" }))
            .expect("generate reply");
        let password = password
            .get("password")
            .and_then(Value::as_str)
            .expect("password");
        assert_eq!(password.len(), config::load().password_length);

        // -------------------------------------------------------------------
        // Passkeys
        // -------------------------------------------------------------------
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;

            // There is no GTK main loop in the test, so answer prompts from a
            // helper thread the same way the window does.
            let stop = Arc::new(AtomicBool::new(false));
            let prompter = {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        if let Some(prompt) = crate::passkeys::take_prompt() {
                            crate::passkeys::answer_prompt(prompt.id, Some(0));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                })
            };

            let challenge = crate::passkeys::b64url(b"0123456789abcdef0123456789abcdef");
            let user_id = crate::passkeys::b64url(b"user-1234");
            let options = json!({
                "rp": { "id": "example.com", "name": "Example" },
                "user": {
                    "id": user_id,
                    "name": "alice@example.com",
                    "displayName": "Alice"
                },
                "challenge": challenge,
                "pubKeyCredParams": [ { "type": "public-key", "alg": -7 } ],
                "excludeCredentials": [],
                "timeout": 20000,
                "attestation": "none",
                "authenticatorSelection": {
                    "residentKey": "preferred",
                    "userVerification": "preferred"
                }
            });

            let registration = client
                .call(
                    "passkeys-register",
                    json!({
                        "publicKey": options,
                        "origin": "https://example.com",
                        "groupName": "Passkeys",
                    }),
                )
                .expect("passkey register reply");
            let credential = registration.get("response").expect("response");
            assert!(
                credential.get("errorCode").is_none(),
                "unexpected register reply: {credential}"
            );
            let credential_id = credential
                .get("id")
                .and_then(Value::as_str)
                .expect("credential id")
                .to_string();
            let public_key_spki = credential
                .pointer("/response/publicKey")
                .and_then(Value::as_str)
                .expect("public key")
                .to_string();
            assert_eq!(
                credential
                    .pointer("/response/publicKeyAlgorithm")
                    .and_then(Value::as_i64),
                Some(-7)
            );
            assert!(!credential
                .pointer("/response/attestationObject")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty());
            assert!(db::group_uuid_by_path("Passkeys").is_some());
            assert_eq!(db::passkeys_for_relying_party("example.com").len(), 1);

            // Credentials must survive a save/reload cycle: the browser reads
            // them from the file on the next session, not from memory.
            db::save().expect("save passkey");
            db::lock();
            db::open(home.join("test.kdbx"), "master-password".into()).expect("reopen database");
            let reloaded = db::passkeys_for_relying_party("example.com");
            assert_eq!(reloaded.len(), 1, "passkey lost after reload");
            assert_eq!(reloaded[0].credential_id, credential_id);
            assert_eq!(reloaded[0].user_handle, user_id);

            // Opening and saving the entry in the GUI must not drop the
            // KPEX_PASSKEY_* attributes: the editor rewrites custom fields.
            let edit = db::entry_edit(&reloaded[0].uuid).expect("entry edit");
            db::save_entry_edit(&edit).expect("save entry edit");
            let edited = db::passkeys_for_relying_party("example.com");
            assert_eq!(edited.len(), 1, "passkey lost when the entry is edited");
            assert_eq!(edited[0].credential_id, credential_id);

            // Registering the same credential again is refused.
            let mut excluded = options.clone();
            excluded["excludeCredentials"] = json!([
                { "type": "public-key", "id": credential_id }
            ]);
            let duplicate = client
                .call(
                    "passkeys-register",
                    json!({
                        "publicKey": excluded,
                        "origin": "https://example.com",
                        "groupName": "Passkeys",
                    }),
                )
                .expect("passkey duplicate reply");
            assert_eq!(
                duplicate
                    .pointer("/response/errorCode")
                    .and_then(Value::as_u64),
                Some(21)
            );

            // Sign an assertion and verify it with the registered public key.
            let assertion = client
                .call(
                    "passkeys-get",
                    json!({
                        "publicKey": {
                            "challenge": crate::passkeys::b64url(b"fedcba9876543210fedcba9876543210"),
                            "rpId": "example.com",
                            "allowCredentials": [
                                { "type": "public-key", "id": credential_id, "transports": ["internal"] }
                            ],
                            "timeout": 20000,
                            "userVerification": "preferred"
                        },
                        "origin": "https://example.com",
                    }),
                )
                .expect("passkey get reply");
            let assertion = assertion.get("response").expect("response");
            assert!(
                assertion.get("errorCode").is_none(),
                "unexpected assertion reply: {assertion}"
            );
            assert_eq!(
                assertion.get("id").and_then(Value::as_str),
                Some(credential_id.as_str())
            );
            assert_eq!(
                assertion
                    .pointer("/response/userHandle")
                    .and_then(Value::as_str),
                Some(user_id.as_str())
            );

            use base64::engine::general_purpose::URL_SAFE_NO_PAD;
            use base64::Engine as _;
            use p256::ecdsa::signature::Verifier;
            use p256::ecdsa::{Signature, VerifyingKey};
            use p256::pkcs8::DecodePublicKey;

            let decode = |text: &str| URL_SAFE_NO_PAD.decode(text).expect("base64url");
            let verifying =
                VerifyingKey::from_public_key_der(&decode(&public_key_spki)).expect("public key");
            let signature = Signature::from_der(&decode(
                assertion
                    .pointer("/response/signature")
                    .and_then(Value::as_str)
                    .expect("signature"),
            ))
            .expect("signature DER");
            let authenticator_data = decode(
                assertion
                    .pointer("/response/authenticatorData")
                    .and_then(Value::as_str)
                    .expect("authenticator data"),
            );
            let client_data = decode(
                assertion
                    .pointer("/response/clientDataJSON")
                    .and_then(Value::as_str)
                    .expect("client data"),
            );
            // WebAuthn signs authData || SHA-256(clientDataJSON).
            let mut signed = authenticator_data.clone();
            signed.extend(Sha256::digest(&client_data));
            verifying
                .verify(&signed, &signature)
                .expect("assertion signature");

            // The raw client data must not be what was signed.
            let mut raw = authenticator_data;
            raw.extend(&client_data);
            assert!(
                verifying.verify(&raw, &signature).is_err(),
                "signature must cover the client-data hash, not the raw JSON"
            );

            // An unknown relying party produces the "no logins" error.
            let missing = client
                .call(
                    "passkeys-get",
                    json!({
                        "publicKey": {
                            "challenge": crate::passkeys::b64url(b"0000000000000000"),
                            "rpId": "other.example",
                            "allowCredentials": []
                        },
                        "origin": "https://other.example",
                    }),
                )
                .expect("passkey missing reply");
            assert_eq!(
                missing
                    .pointer("/response/errorCode")
                    .and_then(Value::as_u64),
                Some(15)
            );

            stop.store(true, Ordering::SeqCst);
            prompter.join().expect("prompt thread");
        }

        // Locking invalidates the database for all following requests.
        client
            .call("lock-database", json!({}))
            .expect("lock reply");
        assert!(!db::is_open());
        let locked = client.call_error("get-databasehash", json!({}));
        assert_eq!(
            locked.get("errorCode").and_then(Value::as_str),
            Some("1"),
            "unexpected reply: {locked}"
        );

        let _ = std::fs::remove_dir_all(&home);
    }
}
