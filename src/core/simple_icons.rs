//! Brand icons cached as a symbolic GTK icon theme.
//!
//! The entry icon picker used to list every symbolic icon installed on the
//! system. It now offers the [Simple Icons](https://simple-icons.org) set
//! instead, which contains one icon per brand (GitHub, Google, 1Password,
//! …) and matches what password-manager users expect to pick from. Brand icons
//! that Simple Icons does not cover are complemented with the
//! [Font Awesome](https://fontawesome.com) brands set.
//!
//! The repositories are checked out locally while developing, so the cache is
//! rebuilt whenever the checkout changes. Installed builds fall back to
//! downloading the branches from GitHub, and the GitHub commit is compared
//! before a new Simple Icons tarball is fetched. In both cases the icons are
//! stored in `$XDG_CACHE_HOME/keepassgtk/simple-icons` (and
//! `…/simple-icons/font-awesome` for the complement) as
//! `<slug>-symbolic.svg`, which makes GTK render them with the current text
//! color like any other symbolic icon.
//!
//! The cache directories are registered as icon theme search paths. GTK does
//! not watch directories added that way, so the paths are registered again
//! after a background update to invalidate their icon lookup cache.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// GitHub repository that provides the main icon set.
const REPOSITORY: &str = "simple-icons/simple-icons";
/// Branch used for the fallback download when the commit cannot be resolved.
const BRANCH: &str = "develop";
/// GitHub repository that complements Simple Icons with extra brand icons.
const FONT_AWESOME_REPOSITORY: &str = "FortAwesome/Font-Awesome";
/// Branch of the Font Awesome repository that holds the brand SVGs.
const FONT_AWESOME_REF: &str = "7.x";
/// Do not ask GitHub for a new commit more often than this.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

static REMOTE_SYNC_STARTED: AtomicBool = AtomicBool::new(false);
static FONT_AWESOME_SYNC_STARTED: AtomicBool = AtomicBool::new(false);

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn cache_home() -> PathBuf {
    match std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => home_dir().join(".cache"),
    }
}

/// Root registered in the GTK icon theme search path. It contains a
/// `hicolor/symbolic/apps` tree, so normal theme fallback keeps working.
pub fn cache_root() -> PathBuf {
    match std::env::var_os("KEEPASSGTK_SIMPLE_ICONS_CACHE") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => cache_home().join("keepassgtk").join("simple-icons"),
    }
}

fn theme_dir() -> PathBuf {
    cache_root().join("hicolor")
}

fn icons_dir() -> PathBuf {
    theme_dir().join("symbolic").join("apps")
}

/// Root of the Font Awesome complement. Keeping it in a separate theme tree
/// lets the Simple Icons cache be replaced without touching these icons.
fn font_awesome_root() -> PathBuf {
    cache_root().join("font-awesome")
}

fn font_awesome_theme_dir() -> PathBuf {
    font_awesome_root().join("hicolor")
}

fn font_awesome_icons_dir() -> PathBuf {
    font_awesome_theme_dir().join("symbolic").join("apps")
}

fn fingerprint_path() -> PathBuf {
    cache_root().join("fingerprint")
}

fn commit_path() -> PathBuf {
    cache_root().join("remote-commit")
}

fn last_check_path() -> PathBuf {
    cache_root().join("last-check")
}

fn font_awesome_fingerprint_path() -> PathBuf {
    font_awesome_root().join("fingerprint")
}

fn font_awesome_last_check_path() -> PathBuf {
    font_awesome_root().join("last-check")
}

/// Directory with the icons of a local Simple Icons checkout.
///
/// `KEEPASSGTK_SIMPLE_ICONS_DIR` exists for tests. The other entries cover
/// development builds (the repository lives next to KeepassGTK, inside the
/// `icones` folder) and a future packaged copy of the icons.
fn local_source_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KEEPASSGTK_SIMPLE_ICONS_DIR") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    for candidate in [
        manifest.join("..").join("icones").join("simple-icons").join("icons"),
        manifest.join("..").join("simple-icons").join("icons"),
    ] {
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    let packaged = Path::new("/usr/share/keepassgtk/simple-icons/icons");
    if packaged.is_dir() {
        return Some(packaged.to_path_buf());
    }
    None
}

/// Directory with the brand SVGs of a local Font Awesome checkout.
fn local_font_awesome_source_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KEEPASSGTK_FONT_AWESOME_DIR") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let development = manifest
        .join("..")
        .join("icones")
        .join("Font-Awesome")
        .join("svgs-full")
        .join("brands");
    if development.is_dir() {
        return Some(development);
    }
    let packaged = Path::new("/usr/share/keepassgtk/font-awesome/svgs-full/brands");
    if packaged.is_dir() {
        return Some(packaged.to_path_buf());
    }
    None
}

fn has_icons() -> bool {
    has_svg(icons_dir())
}

fn has_font_awesome_icons() -> bool {
    has_svg(font_awesome_icons_dir())
}

fn has_svg(directory: PathBuf) -> bool {
    fs::read_dir(directory)
        .map(|mut entries| {
            entries.any(|entry| {
                entry
                    .ok()
                    .map(|entry| entry.path().extension().is_some_and(|ext| ext == "svg"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, contents);
}

/// Names offered by the icon picker, sorted and including the `-symbolic`
/// suffix that GTK uses to recolor the SVG with the current text color.
/// Both the Simple Icons set and its Font Awesome complement are merged.
pub fn icon_names() -> Vec<String> {
    let mut names = svg_names(icons_dir());
    names.extend(svg_names(font_awesome_icons_dir()));
    names.sort();
    names.dedup();
    names
}

fn svg_names(directory: PathBuf) -> Vec<String> {
    fs::read_dir(directory)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.ends_with("-symbolic.svg"))
                .map(|name| name.trim_end_matches(".svg").to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Stems (without the symbolic suffix) already provided by Simple Icons.
/// Font Awesome only contributes icons that are not in this list.
fn simple_icon_stems() -> HashSet<String> {
    svg_names(icons_dir())
        .into_iter()
        .map(|name| {
            name.trim_end_matches("-symbolic")
                .to_lowercase()
        })
        .collect()
}

/// Prepares the caches and registers them in the icon theme search path.
///
/// Local checkouts are copied synchronously so the picker is complete on the
/// first window. Without a checkout the downloads run in the background; the
/// search paths are registered again from the main loop when they finish.
pub fn prepare(theme: &gtk4::IconTheme) {
    let root = cache_root();
    let fa_root = font_awesome_root();
    let _ = fs::create_dir_all(icons_dir());
    let _ = fs::create_dir_all(font_awesome_icons_dir());
    theme.add_search_path(&root);
    theme.add_search_path(&fa_root);

    let mut simple_local = false;
    if let Some(source) = local_source_dir() {
        let fingerprint = directory_fingerprint(&source);
        if read_trimmed(&fingerprint_path()).as_deref() != Some(fingerprint.as_str())
            || !has_icons()
        {
            match install_from_directory(&source) {
                Ok(()) => {
                    write_file(&fingerprint_path(), &fingerprint);
                    // Registering the same path again discards GTK's lookup
                    // cache, which is needed when the theme was empty above.
                    theme.add_search_path(&root);
                }
                Err(error) => {
                    eprintln!("keepassgtk: could not cache Simple Icons: {error}");
                }
            }
        }
        simple_local = true;
    }

    if let Some(source) = local_font_awesome_source_dir() {
        if let Err(error) = install_font_awesome_if_needed(&source) {
            eprintln!("keepassgtk: could not cache Font Awesome icons: {error}");
        }
        theme.add_search_path(&fa_root);
    } else if simple_local {
        start_font_awesome_remote_sync();
    }

    if !simple_local {
        start_remote_sync();
    }
}

/// Downloads the Simple Icons set (and then the Font Awesome complement) from
/// GitHub when the cached copy is missing or older than the current branch.
fn start_remote_sync() {
    if REMOTE_SYNC_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(error) = sync_from_github() {
            eprintln!("keepassgtk: Simple Icons update failed: {error}");
        }
        if let Err(error) = sync_font_awesome_from_github() {
            eprintln!("keepassgtk: Font Awesome update failed: {error}");
        }
    });
}

/// Downloads only the Font Awesome complement when Simple Icons came from a
/// local checkout.
fn start_font_awesome_remote_sync() {
    if FONT_AWESOME_SYNC_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(error) = sync_font_awesome_from_github() {
            eprintln!("keepassgtk: Font Awesome update failed: {error}");
        }
    });
}

fn sync_from_github() -> Result<(), String> {
    let last_check = read_trimmed(&last_check_path())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    if has_icons() && now_seconds().saturating_sub(last_check) < CHECK_INTERVAL.as_secs() {
        return Ok(());
    }

    let result = (|| {
        let commit = latest_commit();
        let cached = read_trimmed(&commit_path());
        if let Some(commit) = commit.as_deref() {
            if cached.as_deref() == Some(commit) && has_icons() {
                return Ok(());
            }
        }
        let archive = download_archive(commit.as_deref())?;
        let fingerprint = match commit.as_deref() {
            Some(commit) => format!("github:{commit}"),
            None => format!("github:{BRANCH}:{}", now_seconds()),
        };
        let staging = unpack_archive(&archive)?;
        install_theme(&staging)?;
        write_file(&fingerprint_path(), &fingerprint);
        if let Some(commit) = commit {
            write_file(&commit_path(), &commit);
        }
        refresh_icon_theme();
        Ok(())
    })();

    write_file(&last_check_path(), &now_seconds().to_string());
    result
}

fn sync_font_awesome_from_github() -> Result<(), String> {
    let last_check = read_trimmed(&font_awesome_last_check_path())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    if has_font_awesome_icons()
        && now_seconds().saturating_sub(last_check) < CHECK_INTERVAL.as_secs()
    {
        return Ok(());
    }

    let result = (|| {
        let archive = download_font_awesome_archive()?;
        let staging = unpack_font_awesome_archive(&archive)?;
        install_font_awesome_theme(&staging)?;
        write_file(
            &font_awesome_fingerprint_path(),
            &format!("github:{FONT_AWESOME_REF}:{}", now_seconds()),
        );
        refresh_icon_theme();
        Ok(())
    })();

    write_file(&font_awesome_last_check_path(), &now_seconds().to_string());
    result
}

/// Latest commit id of `develop`, or `None` when GitHub cannot be reached.
fn latest_commit() -> Option<String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/commits/{BRANCH}");
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "20",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: keepassgtk",
            &url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    parse_commit(&body)
}

/// Extracts the first `"sha": "…"` value from a GitHub commit response.
fn parse_commit(body: &str) -> Option<String> {
    let rest = body.split_once("\"sha\"")?.1;
    let rest = rest.split_once(':')?.1;
    let rest = rest.split_once('"')?.1;
    let value = rest.split_once('"')?.0;
    if value.len() < 7 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(value.to_string())
}

fn download_archive(commit: Option<&str>) -> Result<PathBuf, String> {
    let url = match commit {
        Some(commit) => {
            format!("https://codeload.github.com/{REPOSITORY}/tar.gz/{commit}")
        }
        None => format!("https://codeload.github.com/{REPOSITORY}/tar.gz/refs/heads/{BRANCH}"),
    };
    let root = cache_root();
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let archive = root.join(format!(".icons-{}.tar.gz", std::process::id()));
    download_to(&url, &archive)?;
    Ok(archive)
}

fn download_font_awesome_archive() -> Result<PathBuf, String> {
    let url = format!(
        "https://codeload.github.com/{FONT_AWESOME_REPOSITORY}/tar.gz/refs/heads/{FONT_AWESOME_REF}"
    );
    let root = font_awesome_root();
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let archive = root.join(format!(".brands-{}.tar.gz", std::process::id()));
    download_to(&url, &archive)?;
    Ok(archive)
}

fn download_to(url: &str, archive: &Path) -> Result<(), String> {
    let status = Command::new("curl")
        .args(["-fL", "--retry", "2", "--max-time", "600", "-o"])
        .arg(archive)
        .arg(url)
        .status()
        .map_err(|error| format!("curl: {error}"))?;
    if !status.success() {
        let _ = fs::remove_file(archive);
        return Err(format!("download failed ({status})"));
    }
    Ok(())
}

/// Extracts `icons/*.svg` from the Simple Icons tarball into a staging theme.
fn unpack_archive(archive: &Path) -> Result<PathBuf, String> {
    let root = cache_root();
    let staging = root.join(format!(".stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let apps = staging.join("hicolor").join("symbolic").join("apps");
    fs::create_dir_all(&apps).map_err(|error| error.to_string())?;

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(&apps)
        .args(["--strip-components=2", "--wildcards", "*/icons/*.svg"])
        .status()
        .map_err(|error| format!("tar: {error}"))?;
    let _ = fs::remove_file(archive);
    if !status.success() {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("extract failed ({status})"));
    }

    add_symbolic_suffix(&apps)?;
    if !apps
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir_all(&staging);
        return Err("the archive did not contain icons".into());
    }
    Ok(staging)
}

/// Extracts `svgs-full/brands/*.svg` from the Font Awesome tarball, dropping
/// every icon that Simple Icons already provides.
fn unpack_font_awesome_archive(archive: &Path) -> Result<PathBuf, String> {
    let root = font_awesome_root();
    let staging = root.join(format!(".stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let apps = staging.join("hicolor").join("symbolic").join("apps");
    fs::create_dir_all(&apps).map_err(|error| error.to_string())?;

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(&apps)
        .args([
            "--strip-components=3",
            "--wildcards",
            "*/svgs-full/brands/*.svg",
        ])
        .status()
        .map_err(|error| format!("tar: {error}"))?;
    let _ = fs::remove_file(archive);
    if !status.success() {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("extract failed ({status})"));
    }

    add_symbolic_suffix(&apps)?;
    remove_simple_icon_duplicates(&apps)?;
    if !apps
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir_all(&staging);
        return Err("the archive did not contain brand icons".into());
    }
    Ok(staging)
}

fn install_from_directory(source: &Path) -> Result<(), String> {
    let root = cache_root();
    let staging = root.join(format!(".stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let apps = staging.join("hicolor").join("symbolic").join("apps");
    fs::create_dir_all(&apps).map_err(|error| error.to_string())?;

    let entries = fs::read_dir(source).map_err(|error| error.to_string())?;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "svg") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let target = apps.join(icon_file_name(name));
        fs::copy(&path, &target).map_err(|error| error.to_string())?;
    }
    install_theme(&staging)
}

fn install_font_awesome_if_needed(source: &Path) -> Result<(), String> {
    let fingerprint = directory_fingerprint(source);
    if read_trimmed(&font_awesome_fingerprint_path()).as_deref() == Some(fingerprint.as_str())
        && has_font_awesome_icons()
    {
        return Ok(());
    }
    let root = font_awesome_root();
    let staging = root.join(format!(".stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let apps = staging.join("hicolor").join("symbolic").join("apps");
    fs::create_dir_all(&apps).map_err(|error| error.to_string())?;

    let existing = simple_icon_stems();
    let entries = fs::read_dir(source).map_err(|error| error.to_string())?;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "svg") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let stem = name.trim_end_matches("-symbolic");
        // Simple Icons is the primary source: do not cache an icon that it
        // already covers.
        if existing.contains(&stem.to_lowercase()) {
            continue;
        }
        let target = apps.join(icon_file_name(stem));
        fs::copy(&path, &target).map_err(|error| error.to_string())?;
    }
    install_font_awesome_theme(&staging)?;
    write_file(&font_awesome_fingerprint_path(), &fingerprint);
    Ok(())
}

/// Moves a fully populated Simple Icons staging theme into place.
fn install_theme(staging: &Path) -> Result<(), String> {
    install_theme_at(staging, &theme_dir(), "simple")
}

/// Moves a fully populated Font Awesome staging theme into place.
fn install_font_awesome_theme(staging: &Path) -> Result<(), String> {
    install_theme_at(staging, &font_awesome_theme_dir(), "font-awesome")
}

fn install_theme_at(staging: &Path, target: &Path, tag: &str) -> Result<(), String> {
    let backup = cache_root().join(format!(".old-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&backup);
    if target.exists() {
        fs::rename(target, &backup).map_err(|error| error.to_string())?;
    }
    if let Err(error) = fs::rename(staging.join("hicolor"), target) {
        let _ = fs::rename(&backup, target);
        let _ = fs::remove_dir_all(staging);
        return Err(error.to_string());
    }
    let _ = fs::remove_dir_all(staging);
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

fn add_symbolic_suffix(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.extension().is_none_or(|extension| extension != "svg") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let new_name = icon_file_name(stem);
        if path.file_name().and_then(|name| name.to_str()) != Some(new_name.as_str()) {
            fs::rename(&path, directory.join(new_name)).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Drops Font Awesome icons whose name is already present in Simple Icons.
fn remove_simple_icon_duplicates(directory: &Path) -> Result<(), String> {
    let existing = simple_icon_stems();
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let stem = stem.trim_end_matches("-symbolic");
        if existing.contains(&stem.to_lowercase()) {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

/// Brand files are plain `<slug>.svg`; GTK only recolors an SVG when its name
/// ends in `-symbolic`.
fn icon_file_name(stem: &str) -> String {
    let stem = stem.trim_end_matches("-symbolic");
    format!("{stem}-symbolic.svg")
}

/// Registers the caches again so GTK forgets the icons it could not find while
/// the background download was still running.
fn refresh_icon_theme() {
    let root = cache_root();
    let fa_root = font_awesome_root();
    gtk4::glib::idle_add_once(move || {
        if let Some(display) = gtk4::gdk::Display::default() {
            let theme = gtk4::IconTheme::for_display(&display);
            theme.add_search_path(&root);
            theme.add_search_path(&fa_root);
        }
    });
}

/// Cheap fingerprint of a directory: every file name, size and modification
/// time. A `git pull` changes the timestamps, so the cache is rebuilt even
/// when the checkout is not a Git repository.
fn directory_fingerprint(directory: &Path) -> String {
    let mut entries: Vec<(String, u64, u128)> = fs::read_dir(directory)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| {
                    let metadata = entry.metadata().ok()?;
                    if !metadata.is_file() {
                        return None;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let modified = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0);
                    Some((name, metadata.len(), modified))
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort();

    // FNV-1a: stable across runs and platforms, unlike DefaultHasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, size, modified) in entries {
        for byte in name.as_bytes().iter().chain(size.to_le_bytes().iter()) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for byte in modified.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// Debug helper: number of cached icons (used by the tests).
/// Number of icons in the bundled Simple Icons/Font Awesome lookup.
#[allow(dead_code)]
pub fn cached_icon_count() -> usize {
    icon_names().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_symbolic_suffix_once() {
        assert_eq!(icon_file_name("github"), "github-symbolic.svg");
        assert_eq!(icon_file_name("github-symbolic"), "github-symbolic.svg");
        assert_eq!(icon_file_name("1password"), "1password-symbolic.svg");
    }

    #[test]
    fn parses_a_github_commit_response() {
        let body = r#"{"sha":"0123456789abcdef0123456789abcdef01234567","commit":{}}"#;
        assert_eq!(
            parse_commit(body).as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(parse_commit("not json"), None);
        assert_eq!(parse_commit(r#"{"sha":"nope"}"#), None);
    }

    #[test]
    fn fingerprint_changes_with_content() {
        let directory = std::env::temp_dir().join(format!(
            "keepassgtk-simple-icons-{}-{}",
            std::process::id(),
            now_seconds()
        ));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("a.svg"), "<svg/>").unwrap();
        let first = directory_fingerprint(&directory);
        fs::write(directory.join("a.svg"), "<svg>changed</svg>").unwrap();
        let second = directory_fingerprint(&directory);
        assert_ne!(first, second);
        let _ = fs::remove_dir_all(&directory);
    }
}
