//! Printable HTML export of the selected entries. The output is a standalone
//! file with escaped values and no external assets.

use crate::core::db::EntryInfo;

/// Writes a standalone HTML table with the given title.
pub fn export_html(path: &str, title: &str, entries: &[EntryInfo]) -> Result<(), String> {
    let mut s = String::new();
    s.push_str("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>");
    s.push_str(title);
    s.push_str("</title><style>table{border-collapse:collapse;width:100%}td,th{border:1px solid #ccc;padding:6px}</style></head><body><h1>");
    s.push_str(title);
    s.push_str("</h1><table><tr><th>Title</th><th>Username</th><th>Password</th><th>URL</th><th>Notes</th><th>Group</th></tr>");
    for e in entries {
        s.push_str("<tr>");
        for field in [&e.title, &e.username, &e.password, &e.url, &e.notes, &e.group] {
            s.push_str("<td>");
            s.push_str(&html_escape(field));
            s.push_str("</td>");
        }
        s.push_str("</tr>");
    }
    s.push_str("</table></body></html>");
    std::fs::write(path, s).map_err(|e| e.to_string())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
