//! Runtime translation through gettext.
//!
//! The source language is American English. Catalogs live in
//! `po/<locale>.po` and are compiled to `.mo` files next to the binary during
//! development. Native packages install them under `/usr/share/locale`; the
//! Flatpak build uses `/app/share/locale`.
//! Locale selection is automatic: gettext follows `LANGUAGE`, `LC_ALL`,
//! `LC_MESSAGES` and `LANG`, falling back to English when a catalog has no
//! translation for a message.

use gtk4::glib;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::c_char;
use std::sync::{Mutex, OnceLock};

/// Gettext domain used by every catalog.
pub const DOMAIN: &str = "keepassgtk";

const LC_ALL: i32 = 6;

unsafe extern "C" {
    fn setlocale(category: i32, locale: *const c_char) -> *mut c_char;
    fn bindtextdomain(domainname: *const c_char, dirname: *const c_char) -> *mut c_char;
    fn bind_textdomain_codeset(domainname: *const c_char, codeset: *const c_char) -> *mut c_char;
}

/// Initialize the C locale and point gettext at our catalogs.
///
/// Must run before any translated string is requested and, ideally, before
/// GTK/GLib start reading the locale.
pub fn init() {
    unsafe {
        // Honor LANGUAGE/LC_ALL/LC_MESSAGES/LANG.
        setlocale(LC_ALL, c"".as_ptr());

        if let Ok(domain) = CString::new(DOMAIN) {
            if let Ok(dir) = CString::new(locale_dir()) {
                bindtextdomain(domain.as_ptr(), dir.as_ptr());
            }
            if let Ok(codeset) = CString::new("UTF-8") {
                bind_textdomain_codeset(domain.as_ptr(), codeset.as_ptr());
            }
        }
    }
}

/// Catalog directory. `KPGTK_LOCALEDIR` wins, then the development directory
/// compiled into the binary by `build.rs`, then the system location.
fn locale_dir() -> String {
    if let Ok(dir) = std::env::var("KPGTK_LOCALEDIR") {
        return dir;
    }
    // Inside a Flatpak the application prefix is /app, which is not part of
    // gettext's default search path.
    if std::env::var_os("FLATPAK_ID").is_some() {
        return "/app/share/locale".to_string();
    }
    if let Some(dir) = option_env!("KPGTK_LOCALEDIR_DEV") {
        if std::path::Path::new(dir).is_dir() {
            return dir.to_string();
        }
    }
    "/usr/share/locale".to_string()
}

static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();

/// Translate one message.
///
/// UI literals are `'static`, so the translated strings are cached and leaked
/// once; this keeps every call site able to pass a plain `&'static str` to
/// GTK and libadwaita without cloning.
pub fn tr(msgid: &'static str) -> &'static str {
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(value) = cache.get(msgid) {
        return value;
    }
    let translated = glib::dgettext(Some(DOMAIN), msgid).to_string();
    let leaked: &'static str = Box::leak(translated.into_boxed_str());
    cache.insert(msgid, leaked);
    leaked
}

/// Translate a template and replace its `{}` placeholders in order.
pub fn tr_fmt(msgid: &'static str, args: &[String]) -> String {
    let mut out = tr(msgid).to_string();
    for arg in args {
        match out.find("{}") {
            Some(pos) => out.replace_range(pos..pos + 2, arg),
            None => break,
        }
    }
    out
}

/// Translate a template whose placeholders are named, e.g. `{title}`.
pub fn tr_args(msgid: &'static str, args: &[(&str, &str)]) -> String {
    let mut out = tr(msgid).to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// Translate a static message.
#[macro_export]
macro_rules! tr {
    ($msgid:literal $(,)?) => {
        $crate::i18n::tr($msgid)
    };
}

/// Translate a `{}`-placeholder template and format its arguments.
#[macro_export]
macro_rules! trf {
    ($msgid:literal $(, $arg:expr)* $(,)?) => {{
        let args: Vec<String> = vec![$(format!("{}", $arg)),*];
        $crate::i18n::tr_fmt($msgid, &args)
    }};
}
