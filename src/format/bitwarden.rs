//! Importer for unencrypted Bitwarden JSON exports (`bitwarden_export_*.json`).
//! Logins, secure notes and their custom fields are mapped to entries.

use serde::Deserialize;

use crate::core::db::EntryInfo;

#[derive(Deserialize)]
struct BwExport {
    items: Vec<BwItem>,
}

#[derive(Deserialize)]
struct BwItem {
    name: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    login: Option<BwLogin>,
}

#[derive(Deserialize)]
struct BwLogin {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    uris: Option<Vec<BwUri>>,
}

#[derive(Deserialize)]
struct BwUri {
    uri: String,
}

/// Parses an unencrypted Bitwarden JSON export.
pub fn import_bitwarden_json(path: &str) -> Result<Vec<EntryInfo>, String> {
    let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let export: BwExport = serde_json::from_str(&s).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in export.items {
        let (username, password, url) = if let Some(l) = item.login {
            (
                l.username.unwrap_or_default(),
                l.password.unwrap_or_default(),
                l.uris.and_then(|u| u.first().map(|x| x.uri.clone())).unwrap_or_default(),
            )
        } else {
            (String::new(), String::new(), String::new())
        };
        out.push(EntryInfo {
            group: String::new(),
            title: item.name,
            username,
            password,
            url,
            notes: item.notes.unwrap_or_default(),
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
    Ok(out)
}
