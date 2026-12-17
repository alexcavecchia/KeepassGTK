//! WebAuthn (passkey) support for the browser integration.
//!
//! KeePassXC-Browser sends the raw `PublicKeyCredentialCreationOptions` /
//! `PublicKeyCredentialRequestOptions` dictionaries over the native messaging
//! channel and expects the software authenticator to do the actual key
//! generation and signing. Only ES256 (P-256) credentials are created, which
//! is the algorithm every current browser offers first.
//!
//! Credentials are stored as ordinary entries in the current database using
//! the same `KPEX_PASSKEY_*` attributes as KeePassXC, so passkeys created here
//! can be read by KeePassXC (and vice versa).

use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use rand::rngs::OsRng;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::core::db;

// Error codes understood by the extension (see `kpErrors` in client.js).
pub const E_NO_LOGINS_FOUND: u32 = 15;
pub const E_CREDENTIAL_IS_EXCLUDED: u32 = 21;
pub const E_REQUEST_CANCELED: u32 = 22;
pub const E_EMPTY_PUBLIC_KEY: u32 = 24;
pub const E_INVALID_URL: u32 = 25;
pub const E_ORIGIN_NOT_ALLOWED: u32 = 26;
pub const E_DOMAIN_INVALID: u32 = 27;
pub const E_DOMAIN_RPID_MISMATCH: u32 = 28;
pub const E_NO_SUPPORTED_ALGORITHMS: u32 = 29;
pub const E_UNKNOWN: u32 = 31;
pub const E_INVALID_CHALLENGE: u32 = 32;
pub const E_INVALID_USER_ID: u32 = 33;

/// AAGUID reported for credentials created by KeepassGTK. Keeping the
/// KeePassXC value makes the credentials indistinguishable from KeePassXC's
/// and lets both applications manage each other's passkeys.
const AAGUID: [u8; 16] = [
    0xfd, 0xb1, 0x41, 0xb2, 0x5d, 0x84, 0x44, 0x3e, 0x8a, 0x35, 0x46, 0x98, 0xc2, 0x05, 0xa5, 0x02,
];

/// COSE algorithm identifier for ECDSA over P-256 with SHA-256. This is also
/// the value browsers put in `pubKeyCredParams`.
const ES256: i64 = -7;
const CREDENTIAL_ID_BYTES: usize = 32;

// Authenticator data flags (WebAuthn §6.1).
const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_BE: u8 = 0x08;
const FLAG_BS: u8 = 0x10;
const FLAG_AT: u8 = 0x40;
const FLAG_ED: u8 = 0x80;

const MIN_TIMEOUT_MS: u64 = 15_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

// ---------------------------------------------------------------------------
// Base64url helpers
// ---------------------------------------------------------------------------

/// Encode bytes as URL-safe base64 without padding, the encoding used by the
/// extension and by KeePassXC in the browser protocol.
pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode base64 data tolerating both alphabets and optional padding.
fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let normalized: String = text
        .trim()
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    STANDARD_NO_PAD.decode(normalized.as_bytes()).ok()
}

fn random_bytes(len: usize) -> Vec<u8> {
    use rand::RngCore;
    let mut buffer = vec![0u8; len];
    OsRng.fill_bytes(&mut buffer);
    buffer
}

// ---------------------------------------------------------------------------
// Minimal CBOR encoder
// ---------------------------------------------------------------------------

fn cbor_head(out: &mut Vec<u8>, major: u8, value: u64) {
    let prefix = major << 5;
    if value < 24 {
        out.push(prefix | value as u8);
    } else if value <= u8::MAX as u64 {
        out.push(prefix | 24);
        out.push(value as u8);
    } else if value <= u16::MAX as u64 {
        out.push(prefix | 25);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= u32::MAX as u64 {
        out.push(prefix | 26);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn cbor_uint(out: &mut Vec<u8>, value: u64) {
    cbor_head(out, 0, value);
}

fn cbor_int(out: &mut Vec<u8>, value: i64) {
    if value >= 0 {
        cbor_uint(out, value as u64);
    } else {
        cbor_head(out, 1, (-(value + 1)) as u64);
    }
}

fn cbor_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    cbor_head(out, 2, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn cbor_text(out: &mut Vec<u8>, text: &str) {
    cbor_head(out, 3, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// COSE_Key for an ES256 P-256 public key (RFC 8152 §13.1.1).
fn cose_public_key(signing: &SigningKey) -> Option<Vec<u8>> {
    let point = signing.verifying_key().to_encoded_point(false);
    let x = point.x()?;
    let y = point.y()?;
    if x.len() != 32 || y.len() != 32 {
        return None;
    }

    let mut out = vec![0xA5]; // map(5)
    cbor_uint(&mut out, 1);
    cbor_uint(&mut out, 2); // kty: EC2
    cbor_uint(&mut out, 3);
    cbor_int(&mut out, ES256); // alg: ES256
    cbor_int(&mut out, -1);
    cbor_uint(&mut out, 1); // crv: P-256
    cbor_int(&mut out, -2);
    cbor_bytes(&mut out, x);
    cbor_int(&mut out, -3);
    cbor_bytes(&mut out, y);
    Some(out)
}

/// Attestation object with the "none" attestation format.
fn attestation_object(auth_data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xA3]; // map(3)
    cbor_text(&mut out, "fmt");
    cbor_text(&mut out, "none");
    cbor_text(&mut out, "attStmt");
    out.push(0xA0); // empty map
    cbor_text(&mut out, "authData");
    cbor_bytes(&mut out, auth_data);
    out
}

// ---------------------------------------------------------------------------
// Client confirmation prompt
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Register,
    Authenticate,
}

/// A confirmation request shown by the GTK window.
#[derive(Clone)]
pub struct Prompt {
    pub id: u64,
    pub kind: PromptKind,
    pub rp_id: String,
    pub rp_name: String,
    pub username: String,
    /// Account labels for passkey sign-in. Empty for registration.
    pub accounts: Vec<String>,
    pub timeout_ms: u64,
}

struct PromptState {
    pending: Option<Prompt>,
    active: Option<u64>,
    answer: Option<(u64, Option<usize>)>,
    next_id: u64,
}

fn prompt_state() -> &'static (Mutex<PromptState>, Condvar) {
    static STATE: OnceLock<(Mutex<PromptState>, Condvar)> = OnceLock::new();
    STATE.get_or_init(|| {
        (
            Mutex::new(PromptState {
                pending: None,
                active: None,
                answer: None,
                next_id: 1,
            }),
            Condvar::new(),
        )
    })
}

/// Called from the GTK main thread to pick up a pending confirmation.
pub fn take_prompt() -> Option<Prompt> {
    prompt_state().0.lock().unwrap().pending.take()
}

/// Called from the GTK main thread with the user's decision.
///
/// `selection` is the index into [`Prompt::accounts`] for sign-in prompts and
/// `None` when the user canceled (or the dialog timed out).
pub fn answer_prompt(id: u64, selection: Option<usize>) {
    let (mutex, condvar) = prompt_state();
    let mut state = mutex.lock().unwrap();
    if state.active == Some(id) && state.answer.is_none() {
        state.answer = Some((id, selection));
        condvar.notify_all();
    }
}

/// Ask the user for confirmation and wait for the answer.
///
/// Returns the selected account index, or `None` when the user canceled, the
/// dialog timed out, another prompt is already open, or no GUI is running.
fn request_prompt(prompt: Prompt, timeout: Duration) -> Option<usize> {
    let (mutex, condvar) = prompt_state();
    let mut state = mutex.lock().unwrap();
    if state.pending.is_some() || state.answer.is_some() {
        return None;
    }
    let id = state.next_id;
    state.next_id = state.next_id.wrapping_add(1);
    state.active = Some(id);
    state.pending = Some(Prompt { id, ..prompt });

    let deadline = Instant::now() + timeout;
    loop {
        if let Some((answer_id, selection)) = state.answer.take() {
            if answer_id == id {
                state.pending = None;
                state.active = None;
                return selection;
            }
        }
        let now = Instant::now();
        if now >= deadline {
            state.pending = None;
            state.active = None;
            return None;
        }
        let (guard, _) = condvar
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state = guard;
    }
}

fn prompt_timeout(options: &Value) -> Duration {
    let millis = options
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    Duration::from_millis(millis)
}

// ---------------------------------------------------------------------------
// Origin / RP validation
// ---------------------------------------------------------------------------

/// Parse an origin such as `https://example.com:8443`, returning the scheme
/// and the host. Paths and query strings are not accepted because browsers
/// always send `location.origin`.
fn parse_origin(origin: &str) -> Option<(String, String)> {
    let origin = origin.trim();
    if origin.is_empty()
        || origin
            .chars()
            .any(|c| c == '"' || c == '\\' || c == '<' || c == '>' || c.is_control())
    {
        return None;
    }
    let (scheme, rest) = origin.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = rest.rsplit('@').next().unwrap_or(rest);
    if authority.is_empty() {
        return None;
    }

    let host = if let Some(port) = authority.rsplit_once(':') {
        if port.1.chars().all(|c| c.is_ascii_digit()) && !port.1.is_empty() {
            port.0
        } else {
            authority
        }
    } else {
        authority
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some((scheme, host))
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

fn is_ip_address(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
}

/// Public suffixes we refuse to treat as a relying party. Browsers never
/// allow a page to register directly against a public suffix; this is a
/// defense-in-depth check for a native host that trusts the extension.
const PUBLIC_SUFFIXES: &[&str] = &[
    "com.br", "co.uk", "org.uk", "ac.uk", "co.jp", "com.au", "net.au", "org.au", "co.nz", "com.mx",
    "com.ar", "com.tr", "co.in", "co.za", "com.cn", "com.tw", "co.kr", "com.sg", "com.hk",
    "github.io", "gitlab.io", "vercel.app", "netlify.app", "pages.dev", "workers.dev",
    "herokuapp.com", "appspot.com", "firebaseapp.com", "web.app", "blogspot.com",
    "azurewebsites.net", "cloudfront.net", "s3.amazonaws.com",
];

fn is_public_suffix(host: &str) -> bool {
    PUBLIC_SUFFIXES.iter().any(|suffix| host == *suffix)
}

/// Validate the relying party ID against the effective domain of the origin.
fn validate_rp_id(requested: Option<&str>, host: &str) -> Result<String, u32> {
    if !is_valid_host(host) || is_ip_address(host) {
        return Err(E_DOMAIN_INVALID);
    }
    let Some(rp_id) = requested.filter(|value| !value.is_empty()) else {
        return Ok(host.to_string());
    };
    let rp_id = rp_id.trim_end_matches('.').to_ascii_lowercase();
    if !is_valid_host(&rp_id) || is_ip_address(&rp_id) || is_public_suffix(&rp_id) {
        return Err(E_DOMAIN_RPID_MISMATCH);
    }
    if rp_id == host {
        return Ok(rp_id);
    }
    // A page may only use its own registrable domain or a parent of it.
    if host.ends_with(&format!(".{rp_id}")) && rp_id != "localhost" && rp_id.contains('.') {
        return Ok(rp_id);
    }
    Err(E_DOMAIN_RPID_MISMATCH)
}

/// Validate an origin and return `(origin, host)`.
fn validate_origin(origin: &str) -> Result<(String, String), u32> {
    if origin.trim().is_empty() {
        return Err(E_ORIGIN_NOT_ALLOWED);
    }
    let (_, host) = parse_origin(origin).ok_or(E_INVALID_URL)?;
    if !is_valid_host(&host) || is_ip_address(&host) {
        return Err(E_DOMAIN_INVALID);
    }
    Ok((origin.trim().to_string(), host))
}

// ---------------------------------------------------------------------------
// Option parsing
// ---------------------------------------------------------------------------

fn validated_challenge(options: &Value) -> Result<String, u32> {
    let challenge = options
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or(E_INVALID_CHALLENGE)?;
    if challenge.len() < 16 || b64url_decode(challenge).is_none() {
        return Err(E_INVALID_CHALLENGE);
    }
    Ok(challenge.to_string())
}

fn ensure_es256(options: &Value) -> Result<(), u32> {
    let Some(params) = options.get("pubKeyCredParams").and_then(Value::as_array) else {
        return Ok(());
    };
    if params.is_empty() {
        return Ok(());
    }
    let supported = params.iter().any(|param| {
        param.get("type").and_then(Value::as_str) == Some("public-key")
            && param.get("alg").and_then(Value::as_i64) == Some(ES256)
    });
    if supported {
        Ok(())
    } else {
        Err(E_NO_SUPPORTED_ALGORITHMS)
    }
}

fn credential_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct ExtensionData {
    data: Vec<u8>,
    results: Value,
}

/// Build the CBOR encoded authenticator extension output (`credProps`, `uvm`).
fn build_extensions(options: &Value) -> ExtensionData {
    let extensions = match options.get("extensions").and_then(Value::as_object) {
        Some(value) => value,
        None => return ExtensionData { data: Vec::new(), results: json!({}) },
    };
    let cred_props = extensions
        .get("credProps")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let uvm = extensions.get("uvm").and_then(Value::as_bool).unwrap_or(false);
    if !cred_props && !uvm {
        return ExtensionData { data: Vec::new(), results: json!({}) };
    }

    let mut data = Vec::new();
    cbor_head(&mut data, 5, (cred_props as u64) + (uvm as u64));
    let mut results = Map::new();
    if cred_props {
        cbor_text(&mut data, "credProps");
        data.push(0xA1); // map(1)
        cbor_text(&mut data, "rk");
        data.push(0xF5); // true
        results.insert("credProps".into(), json!({ "rk": true }));
    }
    if uvm {
        cbor_text(&mut data, "uvm");
        data.push(0x81); // array(1)
        data.push(0x83); // array(3)
        cbor_uint(&mut data, 1);
        cbor_uint(&mut data, 1);
        cbor_uint(&mut data, 1);
        results.insert("uvm".into(), json!([[1, 1, 1]]));
    }
    ExtensionData {
        data,
        results: Value::Object(results),
    }
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Register a new passkey, store it in the database and return the
/// `PublicKeyCredential` the extension expects.
pub fn register(options: &Value, origin: &str, group_name: &str) -> Result<Value, u32> {
    if !options.is_object() || options.as_object().map(Map::is_empty).unwrap_or(true) {
        return Err(E_EMPTY_PUBLIC_KEY);
    }
    let (origin, host) = validate_origin(origin)?;
    let challenge = validated_challenge(options)?;
    let rp_id = validate_rp_id(
        options
            .get("rp")
            .and_then(|rp| rp.get("id"))
            .and_then(Value::as_str),
        &host,
    )?;
    let rp_name = options
        .get("rp")
        .and_then(|rp| rp.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| rp_id.clone());

    let user_id = options
        .get("user")
        .and_then(|user| user.get("id"))
        .and_then(Value::as_str)
        .ok_or(E_INVALID_USER_ID)?;
    let user_bytes = b64url_decode(user_id).ok_or(E_INVALID_USER_ID)?;
    if user_bytes.is_empty() || user_bytes.len() > 64 {
        return Err(E_INVALID_USER_ID);
    }
    let username = options
        .get("user")
        .and_then(|user| user.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            options
                .get("user")
                .and_then(|user| user.get("displayName"))
                .and_then(Value::as_str)
        })
        .unwrap_or("passkey")
        .to_string();

    ensure_es256(options)?;

    // The browser excludes credentials that already exist for this account.
    let excluded = credential_ids(options.get("excludeCredentials"));
    let existing = db::passkeys_for_relying_party(&rp_id);
    if existing
        .iter()
        .any(|entry| excluded.contains(&entry.credential_id))
    {
        return Err(E_CREDENTIAL_IS_EXCLUDED);
    }

    let timeout = prompt_timeout(options);
    let prompt = Prompt {
        id: 0,
        kind: PromptKind::Register,
        rp_id: rp_id.clone(),
        rp_name: rp_name.clone(),
        username: username.clone(),
        accounts: Vec::new(),
        timeout_ms: timeout.as_millis() as u64,
    };
    if request_prompt(prompt, timeout).is_none() {
        return Err(E_REQUEST_CANCELED);
    }

    let signing = SigningKey::random(&mut OsRng);
    let private_key_pem = signing
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|_| E_UNKNOWN)?
        .to_string();
    let cose = cose_public_key(&signing).ok_or(E_UNKNOWN)?;
    let spki = signing
        .verifying_key()
        .to_public_key_der()
        .map_err(|_| E_UNKNOWN)?
        .as_bytes()
        .to_vec();
    let credential_id_bytes = random_bytes(CREDENTIAL_ID_BYTES);
    let credential_id = b64url(&credential_id_bytes);

    let extensions = build_extensions(options);
    let attachment = options
        .pointer("/authenticatorSelection/authenticatorAttachment")
        .and_then(Value::as_str)
        .filter(|value| *value == "platform" || *value == "cross-platform")
        .unwrap_or("platform");
    let flags = FLAG_UP
        | FLAG_UV
        | FLAG_BE
        | FLAG_BS
        | FLAG_AT
        | if extensions.data.is_empty() { 0 } else { FLAG_ED };

    let rp_hash = Sha256::digest(rp_id.as_bytes());
    let mut auth_data = Vec::with_capacity(64 + cose.len() + extensions.data.len());
    auth_data.extend_from_slice(&rp_hash);
    auth_data.push(flags);
    auth_data.extend_from_slice(&[0, 0, 0, 0]); // signature counter
    auth_data.extend_from_slice(&AAGUID);
    auth_data.extend_from_slice(&(credential_id_bytes.len() as u16).to_be_bytes());
    auth_data.extend_from_slice(&credential_id_bytes);
    auth_data.extend_from_slice(&cose);
    auth_data.extend_from_slice(&extensions.data);

    let client_data = format!(
        "{{\"type\":\"webauthn.create\",\"challenge\":\"{}\",\"origin\":\"{}\",\"crossOrigin\":false}}",
        json_escape(&challenge),
        json_escape(&origin)
    );
    let attestation = attestation_object(&auth_data);

    let title = format!("{} (Passkey)", if rp_name.is_empty() { &rp_id } else { &rp_name });
    let group = if group_name.trim().is_empty() {
        db::PASSKEY_DEFAULT_GROUP
    } else {
        group_name.trim()
    };
    db::add_passkey_entry(
        db::PasskeyInfo {
            uuid: String::new(),
            title,
            username: username.clone(),
            url: origin.clone(),
            relying_party: rp_id.clone(),
            credential_id: credential_id.clone(),
            user_handle: user_id.to_string(),
            private_key_pem,
            flag_be: true,
            flag_bs: true,
            has_user_handle: true,
        },
        group,
    )
    .map_err(|_| E_UNKNOWN)?;

    Ok(json!({
        "authenticatorAttachment": attachment,
        "id": credential_id,
        "rawId": credential_id,
        "type": "public-key",
        "clientExtensionResults": extensions.results,
        "response": {
            "attestationObject": b64url(&attestation),
            "clientDataJSON": b64url(client_data.as_bytes()),
            "authenticatorData": b64url(&auth_data),
            "publicKey": b64url(&spki),
            "publicKeyAlgorithm": ES256,
            "transports": ["internal"],
            "clientExtensionResults": extensions.results,
        }
    }))
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

/// Sign a WebAuthn assertion with a stored passkey and return the
/// `PublicKeyCredential` for the extension.
pub fn authenticate(options: &Value, origin: &str) -> Result<Value, u32> {
    if !options.is_object() || options.as_object().map(Map::is_empty).unwrap_or(true) {
        return Err(E_EMPTY_PUBLIC_KEY);
    }
    let (origin, host) = validate_origin(origin)?;
    let challenge = validated_challenge(options)?;
    let rp_id = validate_rp_id(options.get("rpId").and_then(Value::as_str), &host)?;

    let allowed = credential_ids(options.get("allowCredentials"));
    let mut candidates: Vec<db::PasskeyInfo> = db::passkeys_for_relying_party(&rp_id)
        .into_iter()
        .filter(|entry| {
            if allowed.is_empty() {
                // Discoverable credentials carry a user handle, which lets the
                // site ask for a passkey without naming one first. KeePassXC
                // checks for the attribute's presence, not for a non-empty
                // value, so mirrors that here.
                entry.has_user_handle
            } else {
                allowed.contains(&entry.credential_id)
            }
        })
        .collect();
    if candidates.is_empty() {
        return Err(E_NO_LOGINS_FOUND);
    }
    candidates.sort_by(|a, b| a.username.cmp(&b.username));

    let accounts: Vec<String> = candidates
        .iter()
        .map(|entry| {
            if entry.username.is_empty() {
                entry.title.clone()
            } else {
                entry.username.clone()
            }
        })
        .collect();
    let timeout = prompt_timeout(options);
    let prompt = Prompt {
        id: 0,
        kind: PromptKind::Authenticate,
        rp_id: rp_id.clone(),
        rp_name: rp_id.clone(),
        username: accounts.first().cloned().unwrap_or_default(),
        accounts,
        timeout_ms: timeout.as_millis() as u64,
    };
    let selected = request_prompt(prompt, timeout).ok_or(E_REQUEST_CANCELED)?;
    let entry = candidates
        .get(selected)
        .or_else(|| candidates.first())
        .cloned()
        .ok_or(E_NO_LOGINS_FOUND)?;

    let signing = SigningKey::from_pkcs8_pem(&entry.private_key_pem).map_err(|_| E_UNKNOWN)?;
    let extensions = build_extensions(options);
    let mut flags = FLAG_UP | FLAG_UV;
    if entry.flag_be {
        flags |= FLAG_BE;
    }
    if entry.flag_bs {
        flags |= FLAG_BS;
    }
    if !extensions.data.is_empty() {
        flags |= FLAG_ED;
    }

    let rp_hash = Sha256::digest(rp_id.as_bytes());
    let mut auth_data = Vec::with_capacity(37 + extensions.data.len());
    auth_data.extend_from_slice(&rp_hash);
    auth_data.push(flags);
    auth_data.extend_from_slice(&[0, 0, 0, 0]); // signature counter
    auth_data.extend_from_slice(&extensions.data);

    let client_data = format!(
        "{{\"type\":\"webauthn.get\",\"challenge\":\"{}\",\"origin\":\"{}\",\"crossOrigin\":false}}",
        json_escape(&challenge),
        json_escape(&origin)
    );

    // WebAuthn §6.3.3: the assertion signs the authenticator data followed by
    // the SHA-256 hash of the client data JSON, not the raw JSON itself.
    let client_data_hash = Sha256::digest(client_data.as_bytes());
    let mut signed = Vec::with_capacity(auth_data.len() + client_data_hash.len());
    signed.extend_from_slice(&auth_data);
    signed.extend_from_slice(&client_data_hash);
    let signature: Signature = signing.sign(&signed);
    let signature_der = signature.to_der();

    Ok(json!({
        "authenticatorAttachment": "platform",
        "id": entry.credential_id,
        "rawId": entry.credential_id,
        "type": "public-key",
        "clientExtensionResults": extensions.results,
        "response": {
            "authenticatorData": b64url(&auth_data),
            "clientDataJSON": b64url(client_data.as_bytes()),
            "signature": b64url(signature_der.as_bytes()),
            "userHandle": entry.user_handle,
            "clientExtensionResults": extensions.results,
        }
    }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::VerifyingKey;
    use p256::pkcs8::DecodePublicKey;

    #[test]
    fn base64url_round_trip() {
        let data = [0u8, 1, 2, 250, 251, 252, 253, 254, 255];
        let encoded = b64url(&data);
        assert!(!encoded.contains('='));
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        assert_eq!(b64url_decode(&encoded).as_deref(), Some(&data[..]));
        // Padded and standard-alphabet input is accepted too.
        assert_eq!(b64url_decode("-_8=").unwrap(), vec![0xfb, 0xff]);
    }

    #[test]
    fn validates_origins_and_relying_parties() {
        assert_eq!(validate_origin("https://example.com").unwrap().1, "example.com");
        assert_eq!(
            validate_origin("https://example.com:8443/login")
                .unwrap()
                .1,
            "example.com"
        );
        assert!(validate_origin("").is_err());
        assert!(validate_origin("file:///tmp/x").is_err());
        assert!(validate_origin("https://exa\"mple.com").is_err());

        assert_eq!(
            validate_rp_id(Some("example.com"), "login.example.com").unwrap(),
            "example.com"
        );
        assert_eq!(
            validate_rp_id(None, "example.com").unwrap(),
            "example.com"
        );
        assert!(validate_rp_id(Some("evil.com"), "example.com").is_err());
        assert!(validate_rp_id(Some("com"), "example.com").is_err());
        assert!(validate_rp_id(Some("co.uk"), "example.co.uk").is_err());
        assert!(validate_rp_id(Some("127.0.0.1"), "127.0.0.1").is_err());
    }

    #[test]
    fn builds_cose_key_and_attestation() {
        let signing = SigningKey::random(&mut OsRng);
        let cose = cose_public_key(&signing).expect("cose");
        assert_eq!(cose[0], 0xA5);
        assert_eq!(&cose[1..3], &[0x01, 0x02]);
        assert_eq!(&cose[3..5], &[0x03, 0x26]);
        // 32-byte x and y coordinates.
        assert_eq!(&cose[8..10], &[0x58, 32]);

        let attestation = attestation_object(b"auth-data");
        assert_eq!(attestation[0], 0xA3);
        let text = String::from_utf8_lossy(&attestation);
        assert!(text.contains("fmt"));
        assert!(text.contains("none"));
        assert!(text.contains("attStmt"));
        assert!(text.contains("authData"));
    }

    #[test]
    fn signatures_verify_against_the_public_key() {
        let signing = SigningKey::random(&mut OsRng);
        let pem = signing.to_pkcs8_pem(LineEnding::LF).unwrap();
        let parsed = SigningKey::from_pkcs8_pem(&pem).unwrap();
        let spki = parsed.verifying_key().to_public_key_der().unwrap();
        let verifying = VerifyingKey::from_public_key_der(spki.as_bytes()).unwrap();

        let message = b"authenticator-data || client-data-json";
        let signature: Signature = parsed.sign(message);
        assert!(verifying.verify(message, &signature).is_ok());
        assert!(verifying.verify(b"different", &signature).is_err());
    }

    #[test]
    fn extension_output_is_cbor() {
        let options = json!({ "extensions": { "credProps": true, "uvm": true, "prf": {} } });
        let extensions = build_extensions(&options);
        assert_eq!(extensions.data[0], 0xA2);
        assert_eq!(extensions.results["credProps"]["rk"], json!(true));
        assert_eq!(extensions.results["uvm"], json!([[1, 1, 1]]));

        let none = build_extensions(&json!({}));
        assert!(none.data.is_empty());
    }
}
