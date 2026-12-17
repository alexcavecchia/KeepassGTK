//! KeePass 1.x (`.kdb`) importer. The file is decrypted and parsed with the
//! legacy cipher and then converted to the regular entry representation.

use crate::core::db::EntryInfo;

/// Decrypts a KeePass 1.x database and returns its entries.
pub fn import_keepass1(path: &str, password: &str) -> Result<Vec<EntryInfo>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let db = keepass::Database::open(&mut file, keepass::DatabaseKey::new().with_password(password))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    fn walk(g: &keepass::db::Group, prefix: &str, out: &mut Vec<EntryInfo>) {
        for e in &g.entries {
            out.push(EntryInfo {
                group: prefix.to_string(),
                title: e.get_title().unwrap_or("").to_string(),
                username: e.get_username().unwrap_or("").to_string(),
                password: e.get_password().unwrap_or("").to_string(),
                url: e.get_url().unwrap_or("").to_string(),
                notes: e.get("Notes").unwrap_or("").to_string(),
                otp: e.get("otp").unwrap_or("").to_string(),
                autotype_sequence: e.autotype.as_ref().and_then(|a| a.sequence.clone()),
                expires: false,
                favorite: false,
                passkey: false,
                has_attachment: false,
                icon_id: e.icon_id,
                icon_name: None,
                custom_icon_uuid: None,
                uuid: e.uuid.to_string(),
            });
        }
        for c in &g.groups {
            let p = if prefix.is_empty() { c.name.clone() } else { format!("{}/{}", prefix, c.name) };
            walk(c, &p, out);
        }
    }
    walk(&db.root, "", &mut out);
    Ok(out)
}
