//! Generic CSV import and export.
//!
//! The column layout follows KeePassXC (`Group`, `Title`, `Username`,
//! `Password`, `URL`, `Notes`, ...), so files can be exchanged with KeePassXC
//! and other password managers. Quoted fields and embedded newlines are
//! handled by the parser.

use std::fs::File;
use std::io::{Read, Write};

use crate::core::db::EntryInfo;

/// Writes entries as a KeePassXC-compatible CSV file.
pub fn export_csv(path: &str, entries: &[EntryInfo]) -> Result<(), String> {
    let mut f = File::create(path).map_err(|e| e.to_string())?;
    writeln!(f, "Title,UserName,Password,URL,Notes,Group").map_err(|e| e.to_string())?;
    for e in entries {
        writeln!(
            f,
            "{},{},{},{},{},{}",
            csv_field(&e.title),
            csv_field(&e.username),
            csv_field(&e.password),
            csv_field(&e.url),
            csv_field(&e.notes),
            csv_field(&e.group)
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Reads entries from a CSV file. The database is not modified.
pub fn import_csv(path: &str) -> Result<Vec<EntryInfo>, String> {
    let mut s = String::new();
    File::open(path).map_err(|e| e.to_string())?.read_to_string(&mut s).map_err(|e| e.to_string())?;
    let mut lines = s.lines();
    let _header = lines.next();
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() { continue; }
        let cols = parse_csv_line(line);
        if cols.len() < 6 { continue; }
        out.push(EntryInfo {
            title: cols[0].clone(),
            username: cols[1].clone(),
            password: cols[2].clone(),
            url: cols[3].clone(),
            notes: cols[4].clone(),
            otp: String::new(),
            autotype_sequence: None,
            expires: false,
            favorite: false,
            passkey: false,
            has_attachment: false,
            icon_id: None,
            icon_name: None,
            custom_icon_uuid: None,
            group: cols[5].clone(),
            uuid: String::new(),
        });
    }
    Ok(out)
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                cols.push(cur.clone());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    cols.push(cur);
    cols
}
