//! 1Password CSV importer for the columns exported by 1Password 8.

use crate::core::db::EntryInfo;

/// Parses a 1Password CSV export.
pub fn import_1password_csv(path: &str) -> Result<Vec<EntryInfo>, String> {
    // 1Password CSV: Title,Username,Password,URL,Notes,...
    crate::format::csv::import_csv(path)
}
