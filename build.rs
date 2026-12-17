use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=po");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let po_dir = manifest.join("po");
    if !po_dir.is_dir() {
        return;
    }

    // OUT_DIR is target/<profile>/build/keepassgtk-<hash>/out.
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let locale_dir = out_dir
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest.join("target/locale"))
        .join("locale");

    let mut compiled = 0usize;
    if let Ok(entries) = std::fs::read_dir(&po_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("po") {
                continue;
            }
            let Some(lang) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if !has_translations(&path) {
                continue;
            }
            let target_dir = locale_dir.join(lang).join("LC_MESSAGES");
            if std::fs::create_dir_all(&target_dir).is_err() {
                continue;
            }
            let target = target_dir.join("keepassgtk.mo");
            let status = Command::new("msgfmt")
                .arg("--check")
                .arg("-o")
                .arg(&target)
                .arg(&path)
                .status();
            if matches!(status, Ok(status) if status.success()) {
                compiled += 1;
            }
        }
    }

    if compiled > 0 {
        println!("cargo:rustc-env=KPGTK_LOCALEDIR_DEV={}", locale_dir.display());
    }
}

/// A catalog counts as translated when it has at least one non-empty msgstr
/// besides the header. Empty catalogs are kept in the repository as
/// translation templates but are not compiled.
fn has_translations(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    text.lines()
        .filter_map(|line| line.trim_start().strip_prefix("msgstr "))
        .any(|value| value != "\"\"" && !value.is_empty())
}
