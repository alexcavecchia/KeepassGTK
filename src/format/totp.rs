//! TOTP import/export.
//!
//! Supports the formats people actually use to move tokens between
//! authenticator apps:
//!
//! * plain `otpauth://` URI lists (Aegis "plain text", 2FAS, Authy workarounds)
//! * Aegis JSON backups (`.json`)
//! * Aegis HTML exports (`.html`)
//! * Google Authenticator migration links (`otpauth-migration://offline?data=`)
//! * andOTP / FreeOTP+ JSON exports
//! * Bitwarden JSON vaults (the `login.totp` field)
//! * bare Base32 secrets, one per line
//!
//! Export mirrors the same formats, so a file written here can be read back
//! by KeepassGTK and by the original apps.

use serde_json::{json, Value};

use crate::core::totp::{self, Algorithm, Encoder, TotpConfig};

/// A token read from an external file, together with the labels the source app
/// stored for it.
#[derive(Clone, Debug)]
pub struct ImportedTotp {
    pub issuer: String,
    pub account: String,
    pub note: String,
    pub favorite: bool,
    pub group: String,
    pub config: TotpConfig,
}

impl ImportedTotp {
    /// Display title: the issuer when known, otherwise the account name, with
    /// `TOTP` as the last resort.
    pub fn title(&self) -> String {
        if !self.issuer.trim().is_empty() {
            self.issuer.trim().to_string()
        } else if !self.account.trim().is_empty() {
            self.account.trim().to_string()
        } else {
            "TOTP".to_string()
        }
    }

    /// URI used both for storing the token and for QR codes.
    pub fn uri(&self) -> String {
        self.config.to_uri(&self.issuer, &self.account)
    }
}

/// Reads a TOTP export, detecting the format from the file contents.
pub fn import_file(path: &std::path::Path) -> Result<Vec<ImportedTotp>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    import_text(&text)
}

/// Parses a TOTP export from memory. Used by the file importer and by tests.
pub fn import_text(text: &str) -> Result<Vec<ImportedTotp>, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(crate::i18n::tr("The file is empty").to_string());
    }
    if trimmed.starts_with("SQLite format 3") {
        return Err(crate::i18n::tr(
            "SQLite databases are not supported. Export the tokens from the authenticator app instead.",
        )
        .to_string());
    }

    let entries = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        import_json(trimmed)?
    } else if trimmed.starts_with('<') {
        match import_xml(trimmed) {
            Ok(Some(entries)) => entries,
            _ => import_html(trimmed)?,
        }
    } else if trimmed.contains("otpauth-migration://") {
        import_migration_text(trimmed)?
    } else if looks_like_base64(trimmed) {
        // TOTP Authenticator (andcom) encrypted backups are a bare Base64
        // blob; anything else falls through to the URI/Base32 list reader.
        match import_totp_authenticator(trimmed) {
            Ok(entries) if !entries.is_empty() => entries,
            _ => import_uri_list(trimmed),
        }
    } else {
        import_uri_list(trimmed)
    };

    if entries.is_empty() {
        return Err(crate::i18n::tr("No TOTP tokens were found in this file").to_string());
    }
    Ok(entries)
}

// ---------------------------------------------------------------------------
// Plain text / otpauth URI lists
// ---------------------------------------------------------------------------

fn import_uri_list(text: &str) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_matches('"');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(entry) = imported_from_uri(line) {
            out.push(entry);
        }
    }
    out
}

fn imported_from_uri(uri: &str) -> Option<ImportedTotp> {
    if uri.to_ascii_lowercase().starts_with("otpauth-migration://") {
        return None;
    }
    let config = totp::parse_config(uri)?;
    let (issuer, account) = if uri.to_ascii_lowercase().starts_with("otpauth://") {
        let label = uri
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/').map(|(_, l)| l))
            .and_then(|l| l.split('?').next())
            .unwrap_or("");
        let label = percent_decode(label);
        let issuer = uri
            .split_once('?')
            .map(|(_, q)| q)
            .and_then(|q| {
                q.split('&').find_map(|pair| {
                    let (k, v) = pair.split_once('=')?;
                    if k.eq_ignore_ascii_case("issuer") {
                        Some(percent_decode(v))
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_default();
        if let Some((prefix, account)) = label.split_once(':') {
            let issuer = if issuer.trim().is_empty() { prefix.trim().to_string() } else { issuer };
            (issuer, account.trim().to_string())
        } else {
            (issuer, label.trim().to_string())
        }
    } else {
        (String::new(), String::new())
    };

    Some(ImportedTotp {
        issuer,
        account,
        note: String::new(),
        favorite: false,
        group: String::new(),
        config,
    })
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

fn import_json(text: &str) -> Result<Vec<ImportedTotp>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| crate::i18n::tr_fmt("Invalid JSON: {}", &[e.to_string()]))?;

    if value.get("items").and_then(Value::as_array).is_some() {
        return Ok(import_bitwarden(&value));
    }
    if let Some(db) = value.get("db") {
        if db.is_string() {
            return Err(crate::i18n::tr(
                "Encrypted Aegis backups are not supported. Export a plain (unencrypted) JSON backup instead.",
            )
            .to_string());
        }
        return Ok(import_aegis(&value));
    }
    if value.get("cipher").is_some() || value.get("salt").is_some() {
        return Err(crate::i18n::tr("Encrypted backups are not supported. Export a plain backup instead.").to_string());
    }
    if value.get("servicesEncrypted").is_some() {
        return Err(crate::i18n::tr("Encrypted 2FAS backups are not supported. Export a plain JSON backup instead.").to_string());
    }
    if value.get("encryptedItems").is_some() || value.get("encryptedKey").is_some() {
        return Err(crate::i18n::tr(
            "Encrypted Ente Auth backups are not supported. Export a plain text file instead.",
        )
        .to_string());
    }
    if value.get("mEncryptedKey").is_some() || value.get("masterKey").is_some() {
        return Err(crate::i18n::tr("Encrypted backups are not supported. Export a plain backup instead.").to_string());
    }

    // Authenticator Pro (Stratum) JSON export.
    if let Some(authenticators) = value.get("Authenticators").and_then(Value::as_array) {
        return Ok(import_stratum(authenticators));
    }
    // 2FAS plain JSON export.
    if let Some(services) = value.get("services").and_then(Value::as_array) {
        return Ok(import_twofas(services));
    }
    // Steam Guard maFile(s).
    if let Some(accounts) = value.get("accounts").and_then(Value::as_object) {
        return Ok(accounts.values().filter_map(import_steam_mafile).collect());
    }
    if value.get("shared_secret").is_some() {
        return Ok(import_steam_mafile(&value).into_iter().collect());
    }
    if let Some(array) = value.as_array() {
        if array
            .first()
            .map(|entry| entry.get("otpGenerator").is_some())
            .unwrap_or(false)
        {
            return Ok(import_duo(array));
        }
        if array
            .first()
            .map(|entry| {
                entry.get("decryptedSecret").is_some() || entry.get("secretSeed").is_some()
            })
            .unwrap_or(false)
        {
            return Ok(import_authy(array));
        }
    }
    // Proton Authenticator plain export.
    if let Some(entries) = value.get("entries").and_then(Value::as_array) {
        if entries
            .first()
            .map(|entry| entry.get("content").map(Value::is_object).unwrap_or(false))
            .unwrap_or(false)
        {
            return Ok(import_proton(entries));
        }
    }

    import_generic_json(&value)
}

/// andOTP and FreeOTP+ store the secret as a JSON byte array; other exports
/// use Base32 strings. Both shapes are accepted.
fn secret_from_value(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => {
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                bytes.push(item.as_u64()? as u8);
            }
            if bytes.is_empty() {
                return None;
            }
            Some(base32::encode(
                base32::Alphabet::Rfc4648 { padding: false },
                &bytes,
            ))
        }
        Value::String(secret) => {
            let secret = secret.trim();
            if secret.is_empty() {
                return None;
            }
            // Bare Base32 as used by FreeOTP+/andOTP.
            Some(secret.trim_end_matches('=').to_string())
        }
        _ => None,
    }
}

/// 2FAS plain JSON (`services` array).
fn import_twofas(services: &[Value]) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for service in services {
        let Some(secret) = service.get("secret").and_then(Value::as_str) else {
            continue;
        };
        let Some(mut config) = totp::parse_config(secret) else { continue };
        let info = service.get("otp").unwrap_or(&Value::Null);
        let kind = info
            .get("tokenType")
            .and_then(Value::as_str)
            .unwrap_or("TOTP")
            .to_ascii_uppercase();
        if kind == "HOTP" {
            continue;
        }
        if kind == "STEAM" {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        }
        if let Some(digits) = info.get("digits").and_then(Value::as_u64) {
            if (1..=10).contains(&digits) && config.encoder != Encoder::Steam {
                config.digits = digits as u32;
            }
        }
        if let Some(period) = info.get("period").and_then(Value::as_u64) {
            if period > 0 {
                config.period = period;
            }
        }
        if let Some(algo) = info.get("algorithm").and_then(Value::as_str) {
            config.algorithm = Algorithm::from_name(algo);
        }
        let name = service.get("name").and_then(Value::as_str).unwrap_or("");
        // 2FAS puts the friendly service name in `name` and the issuer in
        // `otp.issuer`; Aegis prefers `name` when both are present.
        let issuer = if !name.trim().is_empty() {
            name
        } else {
            info.get("issuer").and_then(Value::as_str).unwrap_or("")
        };
        out.push(ImportedTotp {
            issuer: issuer.to_string(),
            account: info
                .get("account")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    out
}

/// Proton Authenticator plain JSON (`entries[].content`).
fn import_proton(entries: &[Value]) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for entry in entries {
        let content = entry.get("content").unwrap_or(&Value::Null);
        let name = content.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(uri) = content.get("uri").and_then(Value::as_str) else {
            continue;
        };
        if let Some(secret) = uri.strip_prefix("steam://") {
            let secret = secret.split(['/', '?']).next().unwrap_or(secret);
            if let Some(mut config) = TotpConfig::new(secret) {
                config.encoder = Encoder::Steam;
                config.digits = totp::STEAM_DIGITS;
                out.push(ImportedTotp {
                    issuer: "Steam".to_string(),
                    account: name.to_string(),
                    note: String::new(),
                    favorite: false,
                    group: String::new(),
                    config,
                });
            }
            continue;
        }
        if let Some(mut imported) = imported_from_uri(uri) {
            if imported.account.is_empty() {
                imported.account = name.to_string();
            }
            out.push(imported);
        }
    }
    out
}

/// Steam Guard `.maFile` (single file or the `accounts` map of the mobile
/// app database). The shared secret is Base64; KeePassXC stores it as Base32.
fn import_steam_mafile(value: &Value) -> Option<ImportedTotp> {
    use base64::Engine;

    let encoded = value.get("shared_secret").and_then(Value::as_str)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    if bytes.is_empty() {
        return None;
    }
    let secret = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &bytes);
    let mut config = TotpConfig::new(&secret)?;
    config.encoder = Encoder::Steam;
    config.digits = totp::STEAM_DIGITS;
    Some(ImportedTotp {
        issuer: "Steam".to_string(),
        account: value
            .get("account_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        note: String::new(),
        favorite: false,
        group: String::new(),
        config,
    })
}

/// Duo Mobile export (JSON array with `otpGenerator` objects).
fn import_duo(entries: &[Value]) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for entry in entries {
        let generator = entry.get("otpGenerator").unwrap_or(&Value::Null);
        if generator.get("counter").is_some() {
            continue; // HOTP
        }
        let Some(secret) = generator.get("otpSecret").and_then(Value::as_str) else {
            continue;
        };
        let Some(config) = totp::parse_config(secret) else { continue };
        out.push(ImportedTotp {
            issuer: String::new(),
            account: entry.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    out
}

/// Authy export produced by the `authy-export` helper: the secret is either
/// `secretSeed` (hex, 7 digits, 10 s period) or `decryptedSecret` (Base32).
fn import_authy(entries: &[Value]) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for entry in entries {
        let (secret, is_authy) = if let Some(seed) = entry.get("secretSeed").and_then(Value::as_str) {
            let Some(bytes) = hex_decode(seed) else { continue };
            (
                base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &bytes),
                true,
            )
        } else if let Some(secret) = entry.get("decryptedSecret").and_then(Value::as_str) {
            (secret.trim().trim_end_matches('=').to_string(), false)
        } else {
            continue;
        };
        let Some(mut config) = TotpConfig::new(&secret) else { continue };
        if let Some(digits) = entry.get("digits").and_then(Value::as_u64) {
            if (1..=10).contains(&digits) {
                config.digits = digits as u32;
            }
        }
        if is_authy {
            config.period = 10;
        }
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        let issuer = entry
            .get("originalIssuer")
            .and_then(Value::as_str)
            .filter(|issuer| !issuer.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                entry
                    .get("originalName")
                    .and_then(Value::as_str)
                    .and_then(|name| name.split_once(':').map(|(issuer, _)| issuer.trim().to_string()))
            })
            .or_else(|| {
                name.split_once(" - ")
                    .map(|(issuer, _)| issuer.trim().to_string())
            })
            .or_else(|| {
                entry
                    .get("accountType")
                    .and_then(Value::as_str)
                    .map(|kind| {
                        let mut chars = kind.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                            None => String::new(),
                        }
                    })
            })
            .unwrap_or_default();
        out.push(ImportedTotp {
            issuer,
            account: name.to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    out
}

/// Authenticator Pro / Stratum JSON export (`Authenticators` array).
fn import_stratum(entries: &[Value]) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    for entry in entries {
        let kind = entry.get("Type").and_then(Value::as_u64).unwrap_or(0);
        if kind == 1 {
            continue; // HOTP
        }
        let Some(secret) = entry.get("Secret").and_then(Value::as_str) else {
            continue;
        };
        let Some(mut config) = totp::parse_config(secret) else { continue };
        config.algorithm = match entry.get("Algorithm").and_then(Value::as_u64) {
            Some(1) => Algorithm::Sha256,
            Some(2) => Algorithm::Sha512,
            _ => Algorithm::Sha1,
        };
        if kind == 4 {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        }
        if let Some(digits) = entry.get("Digits").and_then(Value::as_u64) {
            if (1..=10).contains(&digits) && config.encoder != Encoder::Steam {
                config.digits = digits as u32;
            }
        }
        if let Some(period) = entry.get("Period").and_then(Value::as_u64) {
            if period > 0 {
                config.period = period;
            }
        }
        out.push(ImportedTotp {
            issuer: entry.get("Issuer").and_then(Value::as_str).unwrap_or("").to_string(),
            account: entry
                .get("Username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = text.bytes().filter(|byte| !byte.is_ascii_whitespace()).collect();
    if clean.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// Byte-array or Base32 secret used by the FreeOTP family.
fn secret_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(items) => {
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                bytes.push(item.as_u64()? as u8);
            }
            Some(bytes)
        }
        Value::String(secret) => decode_base32(secret),
        _ => None,
    }
}

fn decode_base32(secret: &str) -> Option<Vec<u8>> {
    let clean = secret.trim().trim_end_matches('=');
    let padding = (8 - clean.len() % 8) % 8;
    let padded = format!("{clean}{}", "=".repeat(padding));
    base32::decode(base32::Alphabet::Rfc4648 { padding: true }, &padded)
}

fn looks_like_base64(text: &str) -> bool {
    let sample = text.trim();
    !sample.is_empty()
        && !sample.contains("://")
        && !sample.contains('{')
        && !sample.contains('[')
        && !sample.contains('<')
        && sample
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'\n' | b'\r' | b' '))
}

/// TOTP Authenticator by andcom: the backup is Base64 of AES-256-CBC data
/// encrypted with SHA-256("TotpAuthenticator") and an all-zero IV. The
/// password is hardcoded by the app itself, so the backup can be read without
/// asking the user for anything.
fn import_totp_authenticator(text: &str) -> Result<Vec<ImportedTotp>, String> {
    use base64::Engine;

    let clean: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    let data = base64::engine::general_purpose::STANDARD
        .decode(clean)
        .map_err(|error| error.to_string())?;
    if data.is_empty() || data.len() % 16 != 0 {
        return Err("not a TOTP Authenticator backup".to_string());
    }

    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let key = {
        use sha2::Digest;
        sha2::Sha256::digest(b"TotpAuthenticator")
    };
    let decryptor = cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &[0u8; 16])
        .map_err(|_| "invalid key".to_string())?;
    let plain = decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(&data)
        .map_err(|_| crate::i18n::tr("Unable to decrypt the TOTP Authenticator backup").to_string())?;
    let text = String::from_utf8_lossy(&plain);

    let value: Value =
        serde_json::from_str(&text).map_err(|_| crate::i18n::tr("Invalid TOTP Authenticator backup").to_string())?;
    let list = value
        .as_object()
        .and_then(|object| object.values().next())
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| text.to_string());
    let entries: Value = serde_json::from_str(&list).unwrap_or(Value::Null);
    let Some(entries) = entries.as_array() else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for entry in entries {
        let base = entry.get("base").and_then(Value::as_u64).unwrap_or(32);
        let Some(secret) = entry.get("key").and_then(Value::as_str) else { continue };
        let bytes = match base {
            16 => hex_decode(secret),
            64 => {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(secret.trim()).ok()
            }
            _ => decode_base32(secret),
        };
        let Some(bytes) = bytes else { continue };
        if bytes.is_empty() {
            continue;
        }
        let secret = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &bytes);
        let Some(config) = TotpConfig::new(&secret) else { continue };
        out.push(ImportedTotp {
            issuer: entry.get("issuer").and_then(Value::as_str).unwrap_or("").to_string(),
            account: entry.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    Ok(out)
}

/// Android preference XML used by FreeOTP, FreeOTP+, Battle.net and TOTP
/// Authenticator. Returns the entries when the file is one of those backups.
fn import_xml(text: &str) -> Result<Option<Vec<ImportedTotp>>, String> {
    let prefs = xml_preferences(text);
    if prefs.is_empty() {
        return Ok(None);
    }

    // Battle.net Authenticator: serial + device secret masked with a key that
    // ships inside the app.
    if let Some(masked) = prefs
        .iter()
        .find(|(name, _)| name == "com.blizzard.messenger.AUTHENTICATOR_DEVICE_SECRET")
        .map(|(_, value)| value.clone())
    {
        let key = hex_decode(
            "398e27fc50276a656065b0e525f4c06c04c61075286b8e7aeda59da9813b5dd6c80d2fb38068773fa59ba47c17ca6c6479015c1d5b8b8f6b9a",
        )
        .unwrap_or_default();
        let unmask = |value: &str| -> String {
            let Some(bytes) = hex_decode(value) else { return String::new() };
            bytes
                .iter()
                .enumerate()
                .map(|(index, byte)| (byte ^ key.get(index).copied().unwrap_or(0)) as char)
                .collect()
        };
        let Some(secret_bytes) = hex_decode(&unmask(&masked)) else {
            return Ok(None);
        };
        let secret = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &secret_bytes);
        let Some(mut config) = TotpConfig::new(&secret) else { return Ok(None) };
        config.digits = 8;
        let serial = prefs
            .iter()
            .find(|(name, _)| name == "com.blizzard.messenger.AUTHENTICATOR_SERIAL")
            .map(|(_, value)| unmask(value))
            .unwrap_or_default();
        return Ok(Some(vec![ImportedTotp {
            issuer: "Battle.net".to_string(),
            account: serial,
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        }]));
    }

    // Authy keeps a JSON array in a `*.key` preference (the file Aegis reads
    // from the Authy app's shared_prefs).
    for (name, value) in &prefs {
        if !name.ends_with(".key") {
            continue;
        }
        let Ok(array) = serde_json::from_str::<Value>(value) else { continue };
        if let Some(entries) = array.as_array() {
            if entries
                .first()
                .map(|entry| entry.get("decryptedSecret").is_some() || entry.get("secretSeed").is_some())
                .unwrap_or(false)
            {
                return Ok(Some(import_authy(entries)));
            }
        }
    }

    // FreeOTP / FreeOTP+ store each token as JSON under its own preference.
    let mut out = Vec::new();
    for (name, value) in &prefs {
        if name == "tokenOrder" {
            continue;
        }
        let Ok(object) = serde_json::from_str::<Value>(value) else { continue };
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("TOTP")
            .to_ascii_lowercase();
        if kind != "totp" {
            continue;
        }
        let Some(secret) = object.get("secret").and_then(secret_bytes) else { continue };
        if secret.is_empty() {
            continue;
        }
        let secret = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &secret);
        let Some(mut config) = TotpConfig::new(&secret) else { continue };
        config.algorithm = Algorithm::from_name(
            object.get("algo").and_then(Value::as_str).unwrap_or("SHA1"),
        );
        if let Some(digits) = object.get("digits").and_then(Value::as_u64) {
            if (1..=10).contains(&digits) {
                config.digits = digits as u32;
            }
        }
        if let Some(period) = object.get("period").and_then(Value::as_u64) {
            if period > 0 {
                config.period = period;
            }
        }
        let issuer = object.get("issuerExt").and_then(Value::as_str).unwrap_or("");
        if issuer.eq_ignore_ascii_case("steam") {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        }
        out.push(ImportedTotp {
            issuer: issuer.to_string(),
            account: object.get("label").and_then(Value::as_str).unwrap_or("").to_string(),
            note: String::new(),
            favorite: false,
            group: String::new(),
            config,
        });
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Collects `<string name="key">value</string>` pairs from an Android
/// preference XML file.
fn xml_preferences(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = find_ci(rest, "<string") {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let tag = &after[..gt];
        let name = tag
            .split_once("name=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(name, _)| name.replace("&amp;", "&"))
            .unwrap_or_default();
        let content = &after[gt + 1..];
        let Some(end) = find_ci(content, "</string>") else { break };
        let value = html_unescape(content[..end].trim());
        if !name.is_empty() {
            out.push((name, value));
        }
        rest = &content[end + 9..];
    }
    out
}

fn import_aegis(value: &Value) -> Vec<ImportedTotp> {
    let db = value.get("db").unwrap_or(value);
    let Some(entries) = db.get("entries").and_then(Value::as_array) else {
        return Vec::new();
    };

    let groups = db
        .get("groups")
        .and_then(Value::as_array)
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group| {
                    let uuid = group.get("uuid")?.as_str()?;
                    let name = group.get("name")?.as_str()?;
                    Some((uuid.to_string(), name.to_string()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut out = Vec::new();
    for entry in entries {
        let type_id = entry.get("type").and_then(Value::as_str).unwrap_or("totp");
        let info = entry.get("info").unwrap_or(&Value::Null);
        let secret = info.get("secret").and_then(Value::as_str).unwrap_or("");
        let Some(mut config) = totp::parse_config(secret) else { continue };
        let encoder = Encoder::from_name(type_id);
        if encoder == Encoder::Steam {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        } else if !type_id.eq_ignore_ascii_case("totp") {
            // HOTP, mOTP and Yandex tokens are not time-based in a way we can
            // reproduce, so skip them instead of importing a wrong code.
            continue;
        }
        if let Some(algo) = info.get("algo").and_then(Value::as_str) {
            config.algorithm = Algorithm::from_name(algo);
        }
        if let Some(digits) = info.get("digits").and_then(Value::as_u64) {
            if (1..=10).contains(&digits) {
                config.digits = digits as u32;
            }
        }
        if let Some(period) = info.get("period").and_then(Value::as_u64) {
            if period > 0 {
                config.period = period;
            }
        }

        let group = entry
            .get("groups")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
            .and_then(Value::as_str)
            .and_then(|uuid| {
                groups
                    .iter()
                    .find(|(group_uuid, _)| group_uuid == uuid)
                    .map(|(_, name)| name.clone())
            })
            .unwrap_or_default();

        out.push(ImportedTotp {
            issuer: entry.get("issuer").and_then(Value::as_str).unwrap_or("").to_string(),
            account: entry.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            note: entry.get("note").and_then(Value::as_str).unwrap_or("").to_string(),
            favorite: entry.get("favorite").and_then(Value::as_bool).unwrap_or(false),
            group,
            config,
        });
    }
    out
}

fn import_generic_json(value: &Value) -> Result<Vec<ImportedTotp>, String> {
    let entries = value
        .as_array()
        .or_else(|| value.get("tokens").and_then(Value::as_array))
        .or_else(|| value.get("entries").and_then(Value::as_array))
        .or_else(|| value.get("accounts").and_then(Value::as_array))
        .ok_or_else(|| crate::i18n::tr("Unsupported JSON backup format").to_string())?;

    let mut out = Vec::new();
    for entry in entries {
        let secret_value = entry
            .get("secret")
            .or_else(|| entry.get("info").and_then(|info| info.get("secret")));
        let secret = match secret_value {
            Some(Value::String(secret)) => secret.trim().to_string(),
            Some(other) => match secret_from_value(other) {
                Some(secret) => secret,
                None => continue,
            },
            None => continue,
        };
        let Some(mut config) = totp::parse_config(&secret) else { continue };

        let type_id = entry
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("totp")
            .to_ascii_lowercase();
        if type_id.contains("hotp") || type_id.contains("motp") {
            continue;
        }
        if type_id.contains("steam") {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        }

        if let Some(digits) = entry
            .get("digits")
            .and_then(Value::as_u64)
            .or_else(|| entry.get("info").and_then(|i| i.get("digits")).and_then(Value::as_u64))
        {
            if (1..=10).contains(&digits) && config.encoder != Encoder::Steam {
                config.digits = digits as u32;
            }
        }
        if let Some(period) = entry
            .get("period")
            .and_then(Value::as_u64)
            .or_else(|| entry.get("info").and_then(|i| i.get("period")).and_then(Value::as_u64))
        {
            if period > 0 {
                config.period = period;
            }
        }
        if let Some(algo) = entry
            .get("algo")
            .and_then(Value::as_str)
            .or_else(|| entry.get("algorithm").and_then(Value::as_str))
            .or_else(|| entry.get("info").and_then(|i| i.get("algo")).and_then(Value::as_str))
        {
            config.algorithm = Algorithm::from_name(algo);
        }

        let issuer = entry
            .get("issuer")
            .or_else(|| entry.get("issuerExt"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let account = entry
            .get("name")
            .or_else(|| entry.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let (issuer, account) = if issuer.is_empty() {
            match account.split_once(':') {
                Some((prefix, rest)) => (prefix.trim().to_string(), rest.trim().to_string()),
                None => (String::new(), account.to_string()),
            }
        } else {
            (issuer.to_string(), account.to_string())
        };

        out.push(ImportedTotp {
            issuer,
            account,
            note: entry.get("note").and_then(Value::as_str).unwrap_or("").to_string(),
            favorite: entry.get("favorite").and_then(Value::as_bool).unwrap_or(false),
            group: entry.get("group").and_then(Value::as_str).unwrap_or("").to_string(),
            config,
        });
    }
    Ok(out)
}

fn import_bitwarden(value: &Value) -> Vec<ImportedTotp> {
    let mut out = Vec::new();
    let Some(items) = value.get("items").and_then(Value::as_array) else {
        return out;
    };
    for item in items {
        if item.get("deletedDate").map(|v| !v.is_null()).unwrap_or(false) {
            continue;
        }
        let Some(otp) = item.get("login").and_then(|login| login.get("totp")).and_then(Value::as_str) else {
            continue;
        };
        if otp.trim().is_empty() {
            continue;
        }
        let Some(config) = totp::parse_config(otp) else { continue };
        out.push(ImportedTotp {
            issuer: item.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            account: item
                .get("login")
                .and_then(|login| login.get("username"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            note: item.get("notes").and_then(Value::as_str).unwrap_or("").to_string(),
            favorite: item.get("favorite").and_then(Value::as_bool).unwrap_or(false),
            group: String::new(),
            config,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Aegis HTML
// ---------------------------------------------------------------------------

fn import_html(text: &str) -> Result<Vec<ImportedTotp>, String> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<table") {
        return Err(crate::i18n::tr("Unsupported HTML backup: no TOTP table found").to_string());
    }

    let mut columns: Vec<String> = Vec::new();
    let mut out = Vec::new();

    let mut rest = text;
    while let Some(start) = find_ci(rest, "<tr") {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let remaining = &after[gt + 1..];
        let end = find_ci(remaining, "</tr>").unwrap_or(remaining.len());
        let row = &remaining[..end];
        rest = &remaining[(end + 5).min(remaining.len())..];

        if columns.is_empty() {
            let headers = cells(row, "th");
            if !headers.is_empty() {
                columns = headers.iter().map(|h| h.to_ascii_lowercase()).collect();
            }
            continue;
        }

        let values = cells(row, "td");
        if values.is_empty() {
            continue;
        }
        let get = |name: &str| -> &str {
            columns
                .iter()
                .position(|column| column == name)
                .and_then(|index| values.get(index))
                .map(String::as_str)
                .unwrap_or("")
        };
        let get_any = |names: &[&str]| -> &str {
            for name in names {
                let value = get(name);
                if !value.is_empty() {
                    return value;
                }
            }
            ""
        };

        let secret = get("secret");
        let Some(mut config) = totp::parse_config(secret) else { continue };
        let type_id = get("type");
        if type_id.eq_ignore_ascii_case("hotp") || type_id.eq_ignore_ascii_case("motp") {
            continue;
        }
        if type_id.eq_ignore_ascii_case("steam") {
            config.encoder = Encoder::Steam;
            config.digits = totp::STEAM_DIGITS;
        }
        let algo = get_any(&["algo", "algorithm"]);
        if !algo.is_empty() {
            config.algorithm = Algorithm::from_name(algo);
        }
        if let Ok(digits) = get("digits").trim().parse::<u32>() {
            if (1..=10).contains(&digits) && config.encoder != Encoder::Steam {
                config.digits = digits;
            }
        }
        if let Ok(period) = get("period").trim().parse::<u64>() {
            if period > 0 {
                config.period = period;
            }
        }

        out.push(ImportedTotp {
            issuer: get("issuer").to_string(),
            account: get_any(&["name", "account"]).to_string(),
            note: get("note").to_string(),
            favorite: get("favorite").eq_ignore_ascii_case("true"),
            group: String::new(),
            config,
        });
    }

    if out.is_empty() {
        // Aegis column names changed over time; fall back to the fixed order
        // used by the exporter when no header could be recognized.
        let mut rest = text;
        while let Some(start) = find_ci(rest, "<tr") {
            let after = &rest[start..];
            let Some(gt) = after.find('>') else { break };
            let remaining = &after[gt + 1..];
            let end = find_ci(remaining, "</tr>").unwrap_or(remaining.len());
            let values = cells(&remaining[..end], "td");
            rest = &remaining[(end + 5).min(remaining.len())..];
            if values.len() < 10 {
                continue;
            }
            let Some(config) = totp::parse_config(&values[9]) else { continue };
            out.push(ImportedTotp {
                issuer: values[0].clone(),
                account: values[1].clone(),
                note: values[5].clone(),
                favorite: values[6].eq_ignore_ascii_case("true"),
                group: String::new(),
                config,
            });
        }
    }

    Ok(out)
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack.to_ascii_lowercase().find(&needle.to_ascii_lowercase())
}

fn cells(row: &str, tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut rest = row;
    while let Some(start) = rest.to_ascii_lowercase().find(&open) {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let content = &after[gt + 1..];
        let Some(end) = content.to_ascii_lowercase().find(&close) else { break };
        out.push(html_unescape(&strip_tags(&content[..end])).trim().to_string());
        rest = &content[end + close.len()..];
    }
    out
}

fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = entity.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        if let Some(decoded) = decoded {
            out.push(decoded);
        } else {
            out.push_str(&after[..=end]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Google Authenticator migration
// ---------------------------------------------------------------------------

fn import_migration_text(text: &str) -> Result<Vec<ImportedTotp>, String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_matches('"');
        let Some(index) = line.find("otpauth-migration://") else { continue };
        let link = &line[index..];
        let Some(data) = link.split_once("data=").map(|(_, data)| data) else {
            continue;
        };
        let data = percent_decode(data.split('&').next().unwrap_or(data));
        out.extend(import_migration_data(&data)?);
    }
    if out.is_empty() {
        return Err(crate::i18n::tr("No tokens were found in the Google Authenticator export").to_string());
    }
    Ok(out)
}

fn import_migration_data(data: &str) -> Result<Vec<ImportedTotp>, String> {
    use base64::Engine;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(data.trim()))
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(data.trim()))
        .map_err(|_| crate::i18n::tr("Invalid Google Authenticator migration data").to_string())?;

    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(key) = read_varint(&bytes, &mut pos) else { break };
        let field = key >> 3;
        let wire = key & 0x07;
        match (field, wire) {
            (1, 2) => {
                let Some(len) = read_varint(&bytes, &mut pos) else { break };
                let end = pos.saturating_add(len as usize);
                if end > bytes.len() {
                    break;
                }
                if let Some(entry) = parse_migration_entry(&bytes[pos..end]) {
                    out.push(entry);
                }
                pos = end;
            }
            (_, 0) => {
                if read_varint(&bytes, &mut pos).is_none() {
                    break;
                }
            }
            (_, 1) => pos += 8,
            (_, 2) => {
                let Some(len) = read_varint(&bytes, &mut pos) else { break };
                pos = pos.saturating_add(len as usize);
            }
            (_, 5) => pos += 4,
            _ => break,
        }
    }
    Ok(out)
}

fn parse_migration_entry(data: &[u8]) -> Option<ImportedTotp> {
    let mut secret = Vec::new();
    let mut name = String::new();
    let mut issuer = String::new();
    let mut algorithm = Algorithm::Sha1;
    let mut digits = totp::DEFAULT_DIGITS;
    let mut kind = 2u64;

    let mut pos = 0usize;
    while pos < data.len() {
        let key = read_varint(data, &mut pos)?;
        let field = key >> 3;
        let wire = key & 0x07;
        match (field, wire) {
            (1, 2) | (2, 2) | (3, 2) => {
                let len = read_varint(data, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                if end > data.len() {
                    return None;
                }
                let value = &data[pos..end];
                match field {
                    1 => secret = value.to_vec(),
                    2 => name = String::from_utf8_lossy(value).into_owned(),
                    _ => issuer = String::from_utf8_lossy(value).into_owned(),
                }
                pos = end;
            }
            (4, 0) => {
                algorithm = match read_varint(data, &mut pos)? {
                    2 => Algorithm::Sha256,
                    3 => Algorithm::Sha512,
                    _ => Algorithm::Sha1,
                };
            }
            (5, 0) => {
                digits = read_varint(data, &mut pos)?.clamp(1, 10) as u32;
            }
            (6, 0) => {
                kind = read_varint(data, &mut pos)?;
            }
            (7, 0) => {
                let _ = read_varint(data, &mut pos)?;
            }
            (_, 0) => {
                read_varint(data, &mut pos)?;
            }
            (_, 1) => pos += 8,
            (_, 2) => {
                let len = read_varint(data, &mut pos)? as usize;
                pos = pos.checked_add(len)?;
            }
            (_, 5) => pos += 4,
            _ => return None,
        }
    }

    if kind != 2 || secret.is_empty() {
        return None;
    }
    let secret = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &secret);
    let mut config = TotpConfig::new(&secret)?;
    config.algorithm = algorithm;
    config.digits = digits;

    Some(ImportedTotp { issuer, account: name, note: String::new(), favorite: false, group: String::new(), config })
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0;
    loop {
        let byte = *data.get(*pos)?;
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Plain text: one `otpauth://` URI per line.
pub fn export_uri_list(entries: &[ImportedTotp]) -> String {
    let mut out = String::new();
    for entry in entries {
        out.push_str(&entry.uri());
        out.push('\n');
    }
    out
}

/// Aegis JSON backup (plain, unencrypted).
pub fn export_aegis_json(entries: &[ImportedTotp]) -> String {
    let db_entries: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let type_id = match entry.config.encoder {
                Encoder::Steam => "steam",
                Encoder::Totp => "totp",
            };
            let mut info = json!({
                "secret": &entry.config.secret,
                "algo": entry.config.algorithm.name(),
                "digits": entry.config.digits,
            });
            if let Some(map) = info.as_object_mut() {
                map.insert("period".into(), json!(entry.config.period));
            }
            json!({
                "type": type_id,
                "uuid": uuid::Uuid::new_v4().to_string(),
                "name": &entry.account,
                "issuer": &entry.issuer,
                "note": &entry.note,
                "favorite": entry.favorite,
                "icon": Value::Null,
                "info": info,
                "groups": [],
            })
        })
        .collect();

    let value = json!({
        "version": 1,
        "header": { "slots": Value::Null, "params": Value::Null },
        "db": {
            "version": 2,
            "entries": db_entries,
            "groups": [],
        },
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Aegis HTML export, including a scannable QR code per token.
pub fn export_aegis_html(entries: &[ImportedTotp]) -> String {
    let mut out = String::new();
    out.push_str("<html><head><title>TOTP Export</title></head><body>\n");
    out.push_str("<h1>TOTP Export</h1>\n<table>\n<tr>");
    for header in [
        "Issuer", "Name", "Type", "QR Code", "UUID", "Note", "Favorite", "Algo", "Digits",
        "Secret", "Counter", "PIN",
    ] {
        out.push_str(&format!("<th>{header}</th>"));
    }
    out.push_str("</tr>\n");

    for entry in entries {
        let type_id = match entry.config.encoder {
            Encoder::Steam => "steam",
            Encoder::Totp => "totp",
        };
        out.push_str("<tr>");
        out.push_str(&format!("<td>{}</td>", html_escape(&entry.issuer)));
        out.push_str(&format!("<td>{}</td>", html_escape(&entry.account)));
        out.push_str(&format!("<td>{type_id}</td>"));
        out.push_str("<td class='qr'>");
        if let Some(svg) = qr_svg(&entry.uri(), 256) {
            out.push_str(&svg);
        }
        out.push_str("</td>");
        out.push_str(&format!("<td>{}</td>", uuid::Uuid::new_v4()));
        out.push_str(&format!("<td>{}</td>", html_escape(&entry.note)));
        out.push_str(&format!("<td>{}</td>", entry.favorite));
        out.push_str(&format!("<td>{}</td>", entry.config.algorithm.name()));
        out.push_str(&format!("<td>{}</td>", entry.config.digits));
        out.push_str(&format!("<td>{}</td>", entry.config.secret));
        out.push_str("<td>-</td><td>-</td>");
        out.push_str("</tr>\n");
    }
    out.push_str("</table>\n");
    out.push_str("<style>table,td,th{border:1px solid #000;border-collapse:collapse;text-align:center}td:not(.qr),th{padding:1em}</style>\n");
    out.push_str("</body></html>\n");
    out
}

/// Google Authenticator migration link (one or more tokens). Scan it with the
/// "Import existing accounts" flow of Google Authenticator or any compatible
/// app.
pub fn export_google_migration(entries: &[ImportedTotp]) -> String {
    use base64::Engine;

    let mut payload = Vec::new();
    for entry in entries {
        let secret = base32::decode(
            base32::Alphabet::Rfc4648 { padding: true },
            &padded_secret(&entry.config.secret),
        )
        .unwrap_or_default();

        let mut message = Vec::new();
        push_len_field(&mut message, 1, &secret);
        push_len_field(&mut message, 2, entry.account.as_bytes());
        push_len_field(&mut message, 3, entry.issuer.as_bytes());
        let algorithm = match entry.config.algorithm {
            Algorithm::Sha1 => 1,
            Algorithm::Sha256 => 2,
            Algorithm::Sha512 => 3,
        };
        push_varint_field(&mut message, 4, algorithm);
        push_varint_field(&mut message, 5, entry.config.digits as u64);
        push_varint_field(&mut message, 6, 2); // TOTP
        push_len_field(&mut payload, 1, &message);
    }
    push_varint_field(&mut payload, 2, 1); // version
    push_varint_field(&mut payload, 3, 1); // batch_size
    push_varint_field(&mut payload, 4, 0); // batch_index
    push_varint_field(&mut payload, 5, 0); // batch_id

    let data = base64::engine::general_purpose::STANDARD.encode(payload);
    format!("otpauth-migration://offline?data={data}")
}

fn padded_secret(secret: &str) -> String {
    match secret.len() % 8 {
        2 => format!("{secret}======"),
        4 => format!("{secret}===="),
        5 => format!("{secret}==="),
        7 => format!("{secret}="),
        _ => secret.to_string(),
    }
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn push_varint_field(out: &mut Vec<u8>, field: u64, value: u64) {
    push_varint(out, (field << 3) | 0);
    push_varint(out, value);
}

fn push_len_field(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    push_varint(out, (field << 3) | 2);
    push_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

/// Renders a QR code as inline SVG. Used by the HTML exporter and the GUI (the
/// GUI draws the module matrix directly with cairo).
pub fn qr_svg(data: &str, size: u32) -> Option<String> {
    let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 4usize;
    let total = width + quiet * 2;
    let colors = code.to_colors();

    let mut path = String::new();
    for y in 0..width {
        let mut x = 0;
        while x < width {
            if colors[y * width + x] == qrcode::Color::Dark {
                let start = x;
                while x < width && colors[y * width + x] == qrcode::Color::Dark {
                    x += 1;
                }
                path.push_str(&format!(
                    "M{},{}h{}v1h-{}z",
                    start + quiet,
                    y + quiet,
                    x - start,
                    x - start
                ));
            } else {
                x += 1;
            }
        }
    }

    Some(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{size}' height='{size}' viewBox='0 0 {total} {total}' shape-rendering='crispEdges'>\
         <rect width='100%' height='100%' fill='#ffffff'/>\
         <path d='{path}' fill='#000000'/></svg>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ImportedTotp {
        ImportedTotp {
            issuer: "GitHub".into(),
            account: "alice".into(),
            note: "work".into(),
            favorite: true,
            group: String::new(),
            config: TotpConfig {
                secret: "JBSWY3DPEHPK3PXP".into(),
                digits: 6,
                period: 30,
                algorithm: Algorithm::Sha1,
                encoder: Encoder::Totp,
            },
        }
    }

    #[test]
    fn parses_uri_list() {
        let text = "otpauth://totp/GitHub:alice?secret=JBSWY3DPEHPK3PXP&issuer=GitHub\n\
                    otpauth://totp/Steam:bob?secret=JBSWY3DPEHPK3PXP&encoder=steam\n";
        let entries = import_text(text).expect("entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].account, "alice");
        assert_eq!(entries[1].config.encoder, Encoder::Steam);
    }

    #[test]
    fn aegis_json_round_trip() {
        let entries = vec![sample()];
        let json = export_aegis_json(&entries);
        let parsed = import_text(&json).expect("parsed");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].issuer, "GitHub");
        assert_eq!(parsed[0].account, "alice");
        assert_eq!(parsed[0].config, entries[0].config);
    }

    #[test]
    fn aegis_html_round_trip() {
        let entries = vec![sample()];
        let html = export_aegis_html(&entries);
        let parsed = import_text(&html).expect("parsed");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].issuer, "GitHub");
        assert_eq!(parsed[0].account, "alice");
        assert_eq!(parsed[0].config, entries[0].config);
    }

    #[test]
    fn aegis_html_header_aliases() {
        let text = r#"<html><body><table>
<thead><tr><th>Type</th><th>Issuer</th><th>Name</th><th>Note</th><th>Secret</th><th>Digits</th><th>Period</th><th>Algorithm</th><th>Counter</th><th>PIN</th></tr></thead>
<tbody>
<tr><td>totp</td><td>Example</td><td>bob</td><td></td><td>JBSWY3DPEHPK3PXP</td><td>8</td><td>60</td><td>SHA256</td><td>-</td><td>-</td></tr>
<tr><td>hotp</td><td>Legacy</td><td>counter</td><td></td><td>JBSWY3DPEHPK3PXP</td><td>6</td><td>30</td><td>SHA1</td><td>1</td><td>-</td></tr>
</tbody></table></body></html>"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "Example");
        assert_eq!(entries[0].config.digits, 8);
        assert_eq!(entries[0].config.period, 60);
        assert_eq!(entries[0].config.algorithm, Algorithm::Sha256);
    }

    #[test]
    fn hotp_uris_are_skipped() {
        let text = "otpauth://hotp/Legacy:user?secret=JBSWY3DPEHPK3PXP&counter=1\n                    otpauth://totp/GitHub:alice?secret=JBSWY3DPEHPK3PXP&issuer=GitHub\n";
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
    }

    #[test]
    fn google_migration_round_trip() {
        let entries = vec![sample()];
        let link = export_google_migration(&entries);
        let parsed = import_text(&link).expect("parsed");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].issuer, "GitHub");
        assert_eq!(parsed[0].account, "alice");
        assert_eq!(parsed[0].config.secret, "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn andotp_json() {
        let text = r#"[{"type":"TOTP","secret":"JBSWY3DPEHPK3PXP","issuer":"GitHub","label":"alice","digits":6,"period":30,"algorithm":"SHA1"}]"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
    }

    #[test]
    fn bitwarden_json() {
        let text = r#"{"items":[{"name":"GitHub","favorite":true,"login":{"username":"alice","totp":"JBSWY3DPEHPK3PXP"}}]}"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert!(entries[0].favorite);
    }

    #[test]
    fn twofas_json() {
        let text = r#"{"schemaVersion":4,"services":[{"name":"GitHub","secret":"JBSWY3DPEHPK3PXP","otp":{"tokenType":"TOTP","account":"alice","issuer":"GitHub","digits":6,"period":30,"algorithm":"SHA1"}},{"name":"Old","secret":"JBSWY3DPEHPK3PXP","otp":{"tokenType":"HOTP","account":"counter"}}]}"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].account, "alice");
    }

    #[test]
    fn proton_authenticator_json() {
        let text = r#"{"entries":[{"content":{"name":"alice","uri":"otpauth://totp/GitHub:alice?secret=JBSWY3DPEHPK3PXP&issuer=GitHub"}},{"content":{"name":"bob","uri":"steam://JBSWY3DPEHPK3PXP"}}]}"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[1].config.encoder, Encoder::Steam);
        assert_eq!(entries[1].issuer, "Steam");
    }

    #[test]
    fn steam_mafile() {
        // Base64 of the ASCII bytes "secret!" while the file stores a real
        // shared secret; only the round trip of the secret matters here.
        let text = r#"{"account_name":"alice","shared_secret":"c2VjcmV0IQ=="}"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].config.encoder, Encoder::Steam);
        assert_eq!(entries[0].account, "alice");
        assert_eq!(entries[0].config.secret, "ONSWG4TFOQQQ");
    }

    #[test]
    fn duo_json() {
        let text = r#"[{"name":"Alice","otpGenerator":{"otpSecret":"JBSWY3DPEHPK3PXP"}},{"name":"Counter","otpGenerator":{"otpSecret":"JBSWY3DPEHPK3PXP","counter":1}}]"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].account, "Alice");
    }

    #[test]
    fn authy_export() {
        let text = r#"[{"name":"GitHub - alice","decryptedSecret":"JBSWY3DPEHPK3PXP","digits":7,"accountType":"github"}]"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].config.digits, 7);
    }

    #[test]
    fn stratum_json() {
        let text = r#"{"Authenticators":[{"Type":2,"Issuer":"GitHub","Username":"alice","Secret":"JBSWY3DPEHPK3PXP","Algorithm":1,"Digits":8,"Period":60,"Counter":0},{"Type":1,"Issuer":"Old","Username":"u","Secret":"JBSWY3DPEHPK3PXP","Algorithm":0,"Digits":6,"Period":30,"Counter":1}]}"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].config.digits, 8);
        assert_eq!(entries[0].config.period, 60);
        assert_eq!(entries[0].config.algorithm, Algorithm::Sha256);
    }

    #[test]
    fn freeotp_xml() {
        let text = r#"<?xml version='1.0' encoding='utf-8' standalone='yes' ?><map>
<string name="tokenOrder">0</string>
<string name="0">{&quot;type&quot;:&quot;TOTP&quot;,&quot;algo&quot;:&quot;SHA1&quot;,&quot;secret&quot;:[72,101,108,108,111,33,222,173,190,239],&quot;digits&quot;:6,&quot;issuerExt&quot;:&quot;GitHub&quot;,&quot;label&quot;:&quot;alice&quot;}</string>
</map>"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].account, "alice");
        assert_eq!(entries[0].config.secret, "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn battlenet_xml() {
        let key = hex_decode(
            "398e27fc50276a656065b0e525f4c06c04c61075286b8e7aeda59da9813b5dd6c80d2fb38068773fa59ba47c17ca6c6479015c1d5b8b8f6b9a",
        )
        .expect("key");
        let mask = |bytes: &[u8]| -> String {
            bytes
                .iter()
                .enumerate()
                .map(|(index, byte)| format!("{:02x}", byte ^ key[index]))
                .collect()
        };
        let secret = mask(b"12345678901234567890");
        let serial = mask(b"BR-1234");
        let text = format!(
            "<map><string name=\"com.blizzard.messenger.AUTHENTICATOR_SERIAL\">{serial}</string>\
             <string name=\"com.blizzard.messenger.AUTHENTICATOR_DEVICE_SECRET\">{secret}</string></map>"
        );
        let entries = import_text(&text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "Battle.net");
        assert_eq!(entries[0].config.digits, 8);
        assert_eq!(entries[0].account, "BR-1234");
    }

    #[test]
    fn totp_authenticator_backup() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        use base64::Engine;

        let inner = r#"[{"base":32,"key":"JBSWY3DPEHPK3PXP","name":"alice","issuer":"GitHub"}]"#;
        let outer = serde_json::json!({ "STATIC_TOTP_CODES_LIST": inner }).to_string();
        let key = {
            use sha2::Digest;
            sha2::Sha256::digest(b"TotpAuthenticator")
        };
        let encrypted = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &[0u8; 16])
            .expect("cipher")
            .encrypt_padded_vec_mut::<Pkcs7>(outer.as_bytes());
        let text = base64::engine::general_purpose::STANDARD.encode(encrypted);
        let entries = import_text(&text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].issuer, "GitHub");
        assert_eq!(entries[0].account, "alice");
        assert_eq!(entries[0].config.secret, "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn authy_xml() {
        let text = r#"<?xml version='1.0' encoding='utf-8' standalone='yes' ?><map>
<string name="com.authy.storage.tokens.authenticator.key">[{&quot;name&quot;:&quot;GitHub - alice&quot;,&quot;decryptedSecret&quot;:&quot;JBSWY3DPEHPK3PXP&quot;,&quot;digits&quot;:7,&quot;accountType&quot;:&quot;github&quot;}]</string>
</map>"#;
        let entries = import_text(text).expect("parsed");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].config.digits, 7);
        assert_eq!(entries[0].issuer, "GitHub");
    }

    #[test]
    fn ente_encrypted_is_rejected() {
        let text = r#"{"encryptedItems":"abc","encryptedKey":"def"}"#;
        assert!(import_text(text).is_err());
    }

    #[test]
    fn qr_svg_renders() {
        let svg = qr_svg("otpauth://totp/x?secret=JBSWY3DPEHPK3PXP", 128).expect("svg");
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("<path"));
    }
}
