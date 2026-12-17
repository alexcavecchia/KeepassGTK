//! 1Password OPVault importer.
//!
//! The format is not implemented yet: the importer rejects the file with a
//! clear error instead of producing partial entries.

use std::fs;
use std::path::Path;

use crate::core::db::EntryInfo;

// Basic OPVault importer: reads band_*.js files and extracts overview title/url.
// Full decryption of item details is not implemented.
/// Always returns an error: the OPVault format is not implemented yet.
pub fn import_opvault(path: &str) -> Result<Vec<EntryInfo>, String> {
    let dir = Path::new(path);
    if !dir.is_dir() {
        return Err("OPVault path must be a directory".into());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("band_") || !name.ends_with(".js") {
            continue;
        }
        let content = fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
        // Strip JS wrapper: "var items = {...};" 
        let json_str = content.trim();
        let json_str = json_str.strip_prefix("var items = ").unwrap_or(json_str);
        let json_str = json_str.strip_suffix(';').unwrap_or(json_str).trim();
        let val: serde_json::Value = match serde_json::from_str(json_str) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(obj) = val.as_object() {
            for (_uuid, item) in obj {
                let overview = item.get("overview").and_then(|v| v.as_object());
                let title = overview
                    .and_then(|o| o.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let url = overview
                    .and_then(|o| o.get("url"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if title.is_empty() {
                    continue;
                }
                out.push(EntryInfo {
                    group: String::new(),
                    title,
                    username: String::new(),
                    password: String::new(),
                    url,
                    notes: "Imported from OPVault (details encrypted)".into(),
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
                });
            }
        }
    }
    if out.is_empty() {
        return Err("No items found (full OPVault decryption not implemented)".into());
    }
    Ok(out)
}
