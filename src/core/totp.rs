//! TOTP (RFC 6238) and Steam token support.
//!
//! [`TotpConfig`] parses `otpauth://totp` URIs, legacy KeePass `TOTP Seed` +
//! `TOTP Settings`, KeePass2 `TimeOtp-*` attributes and bare Base32 secrets.
//! It validates the parameters (1–10 digits, a positive period, SHA-1/256/512)
//! and generates codes, including the five-character Steam alphabet. HOTP and
//! mOTP are rejected because they are not time based.

use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::time::{SystemTime, UNIX_EPOCH};

/// Hash algorithm used by a TOTP token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

impl Algorithm {
    /// Parses an algorithm name (`SHA1`, `SHA256`, `SHA512`, including the
    /// `HMAC-SHA-*` aliases used by some exporters). Unknown names fall back
    /// to SHA-1.
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_uppercase().as_str() {
            "SHA256" | "HMAC-SHA-256" => Self::Sha256,
            "SHA512" | "HMAC-SHA-512" => Self::Sha512,
            _ => Self::Sha1,
        }
    }

    /// Returns the canonical upper-case name stored in `otpauth://` URIs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha512 => "SHA512",
        }
    }
}

/// How the numeric HMAC result is turned into the displayed code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    /// Standard numeric TOTP.
    Totp,
    /// Steam Guard alphabet (`23456789BCDFGHJKMNPQRTVWXY`).
    Steam,
}

impl Encoder {
    /// Parses an encoder name; anything other than `steam` means standard TOTP.
    pub fn from_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("steam") {
            Self::Steam
        } else {
            Self::Totp
        }
    }

    /// Returns the `encoder` value used in `otpauth://` URIs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::Steam => "steam",
        }
    }
}

pub const DEFAULT_DIGITS: u32 = 6;
pub const DEFAULT_PERIOD: u64 = 30;
pub const STEAM_DIGITS: u32 = 5;

const STEAM_ALPHABET: &[u8] = b"23456789BCDFGHJKMNPQRTVWXY";

/// Fully parsed TOTP settings, matching the data KeePassXC stores in the
/// `otp` attribute of an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TotpConfig {
    /// Base32 secret without padding, uppercase.
    pub secret: String,
    pub digits: u32,
    pub period: u64,
    pub algorithm: Algorithm,
    pub encoder: Encoder,
}

impl TotpConfig {
    /// Builds a default configuration (6 digits, 30 s, SHA-1) from a Base32
    /// secret. Returns `None` when the secret is empty or contains characters
    /// outside the Base32 alphabet.
    pub fn new(secret: &str) -> Option<Self> {
        let secret = normalize_secret(secret)?;
        Some(Self {
            secret,
            digits: DEFAULT_DIGITS,
            period: DEFAULT_PERIOD,
            algorithm: Algorithm::Sha1,
            encoder: Encoder::Totp,
        })
    }

    /// True when these settings need extra parameters to be reproduced by a
    /// standard authenticator app (KeePassXC warns about this before showing a
    /// QR code).
    pub fn is_custom(&self) -> bool {
        self.encoder != Encoder::Totp
            || self.digits != DEFAULT_DIGITS
            || self.period != DEFAULT_PERIOD
            || self.algorithm != Algorithm::Sha1
    }

    /// Generates the code for the current system time.
    pub fn code(&self) -> Option<String> {
        self.code_at(now())
    }

    /// Generates the code for an explicit Unix timestamp (seconds). Returns
    /// `None` for invalid parameters or an undecodable secret.
    pub fn code_at(&self, unix_time: u64) -> Option<String> {
        if self.period == 0 || self.digits == 0 || self.digits > 10 {
            return None;
        }
        let secret = padded_secret(&self.secret);
        let secret = base32::decode(base32::Alphabet::Rfc4648 { padding: true }, &secret)?;
        let counter = unix_time / self.period;
        let result = match self.algorithm {
            Algorithm::Sha1 => hmac_sha1(&secret, counter)?,
            Algorithm::Sha256 => hmac_sha256(&secret, counter)?,
            Algorithm::Sha512 => hmac_sha512(&secret, counter)?,
        };
        let offset = (result[result.len() - 1] & 0x0f) as usize;
        if offset + 4 > result.len() {
            return None;
        }
        let mut code = ((result[offset] as u64 & 0x7f) << 24)
            | ((result[offset + 1] as u64) << 16)
            | ((result[offset + 2] as u64) << 8)
            | (result[offset + 3] as u64);

        if self.encoder == Encoder::Steam {
            let mut out = String::new();
            for _ in 0..self.digits {
                out.push(STEAM_ALPHABET[(code % STEAM_ALPHABET.len() as u64) as usize] as char);
                code /= STEAM_ALPHABET.len() as u64;
            }
            Some(out)
        } else {
            let modulus = 10u64.checked_pow(self.digits)?;
            Some(format!("{:0width$}", code % modulus, width = self.digits as usize))
        }
    }

    /// Seconds until the current code changes.
    pub fn remaining(&self) -> u64 {
        self.remaining_at(now())
    }

    /// Seconds until the code for `unix_time` is replaced (a full period when
    /// the timestamp falls exactly on a boundary).
    pub fn remaining_at(&self, unix_time: u64) -> u64 {
        if self.period == 0 {
            return 0;
        }
        let elapsed = unix_time % self.period;
        if elapsed == 0 { self.period } else { self.period - elapsed }
    }

    /// Fraction (0..=1) of the current step that has already elapsed, used by
    /// the progress bars in the UI.
    pub fn progress(&self) -> f64 {
        if self.period == 0 {
            return 0.0;
        }
        (now() % self.period) as f64 / self.period as f64
    }

    /// Serializes the settings as an `otpauth://` URI, the same format
    /// KeePassXC writes when exporting a token as a QR code.
    pub fn to_uri(&self, issuer: &str, account: &str) -> String {
        let issuer = if issuer.trim().is_empty() { "KeepassGTK" } else { issuer.trim() };
        let account = if account.trim().is_empty() { "none" } else { account.trim() };
        let label = format!("{}:{}", percent_encode(issuer), percent_encode(account));
        let mut uri = format!(
            "otpauth://totp/{}?secret={}&period={}&digits={}&issuer={}",
            label,
            percent_encode(&self.secret),
            self.period,
            self.digits,
            percent_encode(issuer),
        );
        if self.encoder == Encoder::Steam {
            uri.push_str("&encoder=steam");
        }
        if self.algorithm != Algorithm::Sha1 {
            uri.push_str("&algorithm=");
            uri.push_str(self.algorithm.name());
        }
        uri
    }

    /// Settings string stored in the `otp` attribute. Uses the `otpauth://`
    /// form, which keeps every option round-trippable.
    pub fn to_attribute(&self, issuer: &str, account: &str) -> String {
        self.to_uri(issuer, account)
    }
}

/// Parses any TOTP representation KeePassXC understands: an `otpauth://`
/// URI, a legacy KeeOtp `key=...` string, KeePassXC's `step;digits` /
/// `step;encoder` compact form, or a bare Base32 secret.
pub fn parse_config(value: &str) -> Option<TotpConfig> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if value.to_ascii_lowercase().starts_with("otpauth://") {
        return parse_otpauth(value);
    }

    if value.to_ascii_lowercase().starts_with("key=") {
        return parse_keeotp(value);
    }

    // KeePassXC's compact `step;digits` / `step;encoder` form carries no
    // secret; it only makes sense together with a `TOTP Seed` field, which
    // [`parse_with_settings`] handles.
    TotpConfig::new(value)
}

fn parse_otpauth(value: &str) -> Option<TotpConfig> {
    // Only time-based tokens are supported. HOTP uses a counter instead of
    // the clock, so importing one as TOTP would silently produce wrong codes.
    let (_, rest) = value.split_once("://")?;
    let kind = rest.split(['/', '?']).next().unwrap_or("");
    if !kind.eq_ignore_ascii_case("totp") {
        return None;
    }
    let query = value.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut secret = String::new();
    let mut digits = DEFAULT_DIGITS;
    let mut period = DEFAULT_PERIOD;
    let mut algorithm = Algorithm::Sha1;
    let mut encoder = Encoder::Totp;

    for pair in query.split('&') {
        let Some((key, raw)) = pair.split_once('=') else {
            continue;
        };
        let decoded = percent_decode(raw);
        match key.to_ascii_lowercase().as_str() {
            "secret" => secret = decoded.trim().to_string(),
            "digits" => digits = decoded.trim().parse().unwrap_or(DEFAULT_DIGITS),
            "period" => period = decoded.trim().parse().unwrap_or(DEFAULT_PERIOD),
            "algorithm" => algorithm = Algorithm::from_name(decoded.trim()),
            "encoder" => encoder = Encoder::from_name(decoded.trim()),
            _ => {}
        }
    }

    let secret = normalize_secret(&secret)?;
    if digits == 0 || digits > 10 || period == 0 {
        return None;
    }
    if encoder == Encoder::Steam {
        // Steam always uses five characters and a 30 second step.
        digits = STEAM_DIGITS;
        if period == 0 {
            period = DEFAULT_PERIOD;
        }
    }
    Some(TotpConfig { secret, digits, period, algorithm, encoder })
}

/// Parses the legacy KeePassXC / KeePass2 layout where the Base32 secret lives
/// in `TOTP Seed` and the compact `step;digits` or `step;encoder` settings in
/// `TOTP Settings`.
pub fn parse_with_settings(secret: &str, settings: &str) -> Option<TotpConfig> {
    let secret = secret.trim();
    let settings = settings.trim();
    if secret.to_ascii_lowercase().starts_with("otpauth://")
        || secret.to_ascii_lowercase().starts_with("key=")
    {
        return parse_config(secret);
    }

    let mut config = TotpConfig::new(secret)?;
    if settings.is_empty() {
        return Some(config);
    }
    let (step, rest) = settings.split_once(';')?;
    config.period = step.trim().parse().ok()?;
    if config.period == 0 {
        return None;
    }
    let rest = rest.trim();
    if rest.eq_ignore_ascii_case("S") || rest.eq_ignore_ascii_case("steam") {
        config.encoder = Encoder::Steam;
        config.digits = STEAM_DIGITS;
    } else if let Ok(digits) = rest.parse::<u32>() {
        if digits == 0 || digits > 10 {
            return None;
        }
        config.digits = digits;
    }
    Some(config)
}

fn parse_keeotp(value: &str) -> Option<TotpConfig> {
    let mut secret = String::new();
    let mut digits = DEFAULT_DIGITS;
    let mut period = DEFAULT_PERIOD;
    let mut algorithm = Algorithm::Sha1;

    for pair in value.split('&') {
        let Some((key, raw)) = pair.split_once('=') else {
            continue;
        };
        let decoded = percent_decode(raw);
        match key.to_ascii_lowercase().as_str() {
            "key" => secret = decoded.trim().to_string(),
            "size" => digits = decoded.trim().parse().unwrap_or(DEFAULT_DIGITS),
            "step" => period = decoded.trim().parse().unwrap_or(DEFAULT_PERIOD),
            "otphashmode" => algorithm = Algorithm::from_name(decoded.trim()),
            _ => {}
        }
    }

    let secret = normalize_secret(&secret)?;
    if digits == 0 || digits > 10 || period == 0 {
        return None;
    }
    Some(TotpConfig { secret, digits, period, algorithm, encoder: Encoder::Totp })
}

/// Uppercases a Base32 secret and strips the padding/whitespace that
/// authenticator apps add. Returns `None` when it contains illegal characters
/// or decodes to nothing.
pub fn normalize_secret(secret: &str) -> Option<String> {
    let cleaned: String = secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .collect::<String>()
        .to_ascii_uppercase();
    if cleaned.is_empty() {
        return None;
    }
    if !cleaned.chars().all(|c| matches!(c, 'A'..='Z' | '2'..='7')) {
        return None;
    }
    let decoded = base32::decode(
        base32::Alphabet::Rfc4648 { padding: true },
        &padded_secret(&cleaned),
    )?;
    if decoded.is_empty() {
        return None;
    }
    Some(cleaned)
}

fn padded_secret(secret: &str) -> String {
    let unpadded = secret.trim_end_matches('=');
    match unpadded.len() % 8 {
        2 => format!("{unpadded}======"),
        4 => format!("{unpadded}===="),
        5 => format!("{unpadded}==="),
        7 => format!("{unpadded}="),
        _ => unpadded.to_string(),
    }
}

/// Convenience wrapper that generates a SHA-1 code from a Base32 secret.
pub fn totp(secret_base32: &str, digits: u32, step: u64) -> Option<String> {
    totp_with(secret_base32, digits, step, Algorithm::Sha1)
}

/// Generate a TOTP code with an explicit hash algorithm.
pub fn totp_with(
    secret_base32: &str,
    digits: u32,
    step: u64,
    algorithm: Algorithm,
) -> Option<String> {
    let mut config = TotpConfig::new(secret_base32)?;
    config.digits = digits;
    config.period = step;
    config.algorithm = algorithm;
    config.code()
}

/// Parse either a bare Base32 secret or an `otpauth://` URI and return the
/// current code. This mirrors what KeePassXC stores in the `otp` attribute.
pub fn totp_from_value(value: &str) -> Option<String> {
    parse_config(value)?.code()
}

/// Seconds left in the current `step`-second window.
pub fn remaining_seconds(step: u64) -> u64 {
    if step == 0 {
        return 0;
    }
    let elapsed = now() % step;
    if elapsed == 0 { step } else { step - elapsed }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hmac_sha1(secret: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

fn hmac_sha256(secret: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

fn hmac_sha512(secret: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = Hmac::<Sha512>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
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

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha1_vector() {
        // RFC 6238 test vector: secret "12345678901234567890", T=59
        let config = TotpConfig {
            secret: normalize_secret("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(),
            digits: 8,
            period: 30,
            algorithm: Algorithm::Sha1,
            encoder: Encoder::Totp,
        };
        assert_eq!(config.code_at(59).as_deref(), Some("94287082"));
    }

    #[test]
    fn parses_otpauth_uri() {
        // Only checks parsing; the code depends on the current time.
        let value = "otpauth://totp/Example:user?secret=JBSWY3DPEHPK3PXP&digits=6&period=30&algorithm=SHA1";
        let code = totp_from_value(value).expect("code");
        assert_eq!(code.len(), 6);
    }

    #[test]
    fn accepts_unpadded_secret() {
        let code = totp_from_value("JBSWY3DPEHPK3PXP").expect("code");
        assert_eq!(code.len(), 6);
    }

    #[test]
    fn parses_steam_encoder() {
        let config = parse_config(
            "otpauth://totp/Steam:bob?secret=JBSWY3DPEHPK3PXP&digits=5&period=30&encoder=steam",
        )
        .expect("config");
        assert_eq!(config.encoder, Encoder::Steam);
        let code = config.code_at(1_700_000_000).expect("steam code");
        assert_eq!(code.len(), 5);
        assert!(code.chars().all(|c| STEAM_ALPHABET.contains(&(c as u8))));
    }

    #[test]
    fn parses_keeotp_legacy() {
        let config = parse_config("key=JBSWY3DPEHPK3PXP&size=6&step=60").expect("config");
        assert_eq!(config.digits, 6);
        assert_eq!(config.period, 60);
    }

    #[test]
    fn rejects_invalid_secret() {
        assert!(parse_config("not base32!").is_none());
    }

    #[test]
    fn rejects_hotp_uris() {
        assert!(parse_config("otpauth://hotp/Example:user?secret=JBSWY3DPEHPK3PXP&counter=1").is_none());
    }

    #[test]
    fn round_trips_uri() {
        let config = parse_config(
            "otpauth://totp/GitHub:alice?secret=JBSWY3DPEHPK3PXP&period=30&digits=6&issuer=GitHub",
        )
        .expect("config");
        let uri = config.to_uri("GitHub", "alice");
        let parsed = parse_config(&uri).expect("round trip");
        assert_eq!(config, parsed);
    }

    #[test]
    fn remaining_counts_down() {
        let config = TotpConfig::new("JBSWY3DPEHPK3PXP").unwrap();
        assert_eq!(config.remaining_at(30), 30);
        assert_eq!(config.remaining_at(31), 29);
        assert_eq!(config.remaining_at(59), 1);
    }
}
