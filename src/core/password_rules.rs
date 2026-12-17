//! Character rules shared by the password generator and the entry editor.
//!
//! A site or application may reject some characters (or require others), so the
//! entry editor can remember a per-entry rule selection. The generator in the
//! entry editor and the "Follow rules required by the site/application" panel both
//! use [`PasswordRules`] to decide which characters are allowed and how a new
//! password is built.

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::core::config;

#[derive(Clone, Copy)]
pub enum GroupKind {
    Chars(&'static str),
    ExtendedAscii,
}

/// Character groups shown as toggle buttons in the password generator.
pub const GROUPS: [(&str, GroupKind); 10] = [
    ("A-Z", GroupKind::Chars("ABCDEFGHIJKLMNOPQRSTUVWXYZ")),
    ("a-z", GroupKind::Chars("abcdefghijklmnopqrstuvwxyz")),
    ("0-9", GroupKind::Chars("0123456789")),
    ("# $ % & @ ^ ~", GroupKind::Chars("#$%&@^~")),
    ("Extended ASCII", GroupKind::ExtendedAscii),
    (".,;:", GroupKind::Chars(".,;:")),
    ("\" '", GroupKind::Chars("\"'")),
    ("\\/|_-", GroupKind::Chars("\\/|_-")),
    ("< > ^ * + ! ? =", GroupKind::Chars("<>^*+!?=")),
    ("{[()]}", GroupKind::Chars("{[()]}")),
];

pub const GROUP_COUNT: usize = GROUPS.len();

/// Expands a character group into its individual characters.
pub fn chars_of(kind: GroupKind) -> Vec<char> {
    match kind {
        GroupKind::Chars(text) => text.chars().collect(),
        GroupKind::ExtendedAscii => (0x80u32..=0xFF).filter_map(char::from_u32).collect(),
    }
}

/// True when `character` is part of the group at `index`.
pub fn group_contains(index: usize, character: char) -> bool {
    GROUPS
        .get(index)
        .map(|(_, kind)| chars_of(*kind).contains(&character))
        .unwrap_or(false)
}

/// Per-entry password rules and generator options.
///
/// The fields mirror the password tab of the generator: the character groups,
/// the extra/excluded characters, hexadecimal mode and the two advanced
/// switches. `length == 0` means "use the global password length".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasswordRules {
    /// "Follow rules required by the site/application".
    pub enabled: bool,
    /// "Do not allow rule changes when typing".
    pub block_changes: bool,
    pub length: u32,
    pub groups: [bool; GROUP_COUNT],
    pub extra: String,
    pub exclude: String,
    pub hex: bool,
    pub similar: bool,
    pub all_groups: bool,
}

impl Default for PasswordRules {
    fn default() -> Self {
        let mut groups = [true; GROUP_COUNT];
        // Same initial selection as the generator window.
        groups[4] = false; // ASCII estendido
        groups[6] = false; // " '
        Self {
            enabled: false,
            block_changes: false,
            length: 0,
            groups,
            extra: String::new(),
            exclude: String::new(),
            hex: false,
            similar: true,
            all_groups: true,
        }
    }
}

impl PasswordRules {
    /// Rules used when the entry has no per-entry configuration: the global
    /// password length with the generator's default selection.
    pub fn global() -> Self {
        let cfg = config::load();
        Self {
            length: cfg.password_length.clamp(1, 128) as u32,
            ..Self::default()
        }
    }

    /// Length to generate, falling back to the configured default and clamped
    /// to 1..=128.
    pub fn effective_length(&self) -> usize {
        if self.length == 0 {
            config::load().password_length.clamp(1, 128)
        } else {
            self.length.clamp(1, 128) as usize
        }
    }

    /// Characters excluded by the rule, including the similar-looking set when
    /// that option is enabled.
    pub fn excluded_chars(&self) -> Vec<char> {
        let mut excluded: Vec<char> = self.exclude.chars().collect();
        if self.similar {
            excluded.extend(['l', 'I', '1', 'o', 'O', '0']);
        }
        excluded
    }

    /// Deduplicated pool of allowed characters for the current selection.
    pub fn selected_pool(&self) -> String {
        let excluded = self.excluded_chars();

        let mut raw = String::new();
        if self.hex {
            raw.push_str("0123456789ABCDEF");
        } else {
            for (index, (_, kind)) in GROUPS.iter().enumerate() {
                if self.groups.get(index).copied().unwrap_or(false) {
                    raw.extend(chars_of(*kind));
                }
            }
            raw.push_str(&self.extra);
        }

        let mut seen = std::collections::HashSet::new();
        raw.chars()
            .filter(|c| !excluded.contains(c) && seen.insert(*c))
            .collect()
    }

    /// True when `character` belongs to the current rule selection.
    pub fn allows(&self, character: char) -> bool {
        self.selected_pool().contains(character)
    }

    /// Indexes of the groups that contain `character`.
    pub fn groups_for(&self, character: char) -> Vec<usize> {
        GROUPS
            .iter()
            .enumerate()
            .filter(|(index, _)| group_contains(*index, character))
            .map(|(index, _)| index)
            .collect()
    }

    /// Generates a random password that satisfies the selected groups.
    pub fn generate(&self) -> String {
        let length = self.effective_length();
        let pool: Vec<char> = self.selected_pool().chars().collect();
        if pool.is_empty() {
            return String::new();
        }
        let excluded = self.excluded_chars();
        let mut rng = rand::thread_rng();

        let mut out: Vec<char> = Vec::with_capacity(length);

        // Guarantee at least one character from each enabled group.
        if self.all_groups && !self.hex {
            for (index, (_, kind)) in GROUPS.iter().enumerate() {
                if !self.groups.get(index).copied().unwrap_or(false) || out.len() >= length {
                    continue;
                }
                let candidates: Vec<char> = chars_of(*kind)
                    .into_iter()
                    .filter(|c| !excluded.contains(c))
                    .collect();
                if !candidates.is_empty() {
                    out.push(candidates[rng.gen_range(0..candidates.len())]);
                }
            }
        }

        while out.len() < length {
            out.push(pool[rng.gen_range(0..pool.len())]);
        }

        // Shuffle so the guaranteed characters are not always at the front.
        for i in (1..out.len()).rev() {
            let j = rng.gen_range(0..=i);
            out.swap(i, j);
        }

        out.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_selection_matches_generator() {
        let rules = PasswordRules::default();
        assert!(rules.groups[0]);
        assert!(!rules.groups[4]);
        assert!(!rules.groups[6]);
        assert!(rules.allows('A'));
        assert!(rules.allows('7'));
        assert!(!rules.allows(' '));
    }

    #[test]
    fn only_selected_groups_are_allowed() {
        let rules = PasswordRules {
            groups: groups_set_digits(),
            ..PasswordRules::default()
        };
        assert!(rules.allows('5'));
        assert!(!rules.allows('a'));
    }

    fn groups_set_digits() -> [bool; GROUP_COUNT] {
        let mut groups = [false; GROUP_COUNT];
        groups[2] = true;
        groups
    }

    #[test]
    fn generated_password_respects_rules() {
        let rules = PasswordRules {
            groups: groups_set_digits(),
            length: 24,
            all_groups: false,
            ..PasswordRules::default()
        };
        let password = rules.generate();
        assert_eq!(password.chars().count(), 24);
        assert!(password.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn extra_characters_join_the_pool() {
        let rules = PasswordRules {
            groups: [false; GROUP_COUNT],
            extra: "é".into(),
            length: 8,
            all_groups: false,
            ..PasswordRules::default()
        };
        assert!(rules.allows('é'));
        assert_eq!(rules.generate(), "éééééééé");
    }

    #[test]
    fn detects_all_groups_for_a_character() {
        let rules = PasswordRules::default();
        assert!(rules.groups_for('A').contains(&0));
        assert!(rules.groups_for('7').contains(&2));
        assert!(rules.groups_for('<').contains(&8));
        assert!(rules.groups_for(' ').is_empty());
    }

    #[test]
    fn json_round_trip() {
        let rules = PasswordRules {
            enabled: true,
            block_changes: true,
            groups: groups_set_digits(),
            ..PasswordRules::default()
        };
        let text = serde_json::to_string(&rules).unwrap();
        let parsed: PasswordRules = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, rules);
    }
}
