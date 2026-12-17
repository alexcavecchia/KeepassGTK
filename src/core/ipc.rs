//! Unix-socket IPC server used by background helpers.
//!
//! The socket lives in `$XDG_RUNTIME_DIR/keepassgtk/keepassgtk.sock` and speaks
//! newline-delimited JSON. The native messaging proxy, the Secret Service
//! bridge and the GNOME Shell extension use it to query state, unlock the
//! database and retrieve entries without starting another GUI process.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread;
use std::time::Duration;

/// Directory that holds the IPC socket.
///
/// A dedicated subdirectory makes the socket reachable from outside the
/// Flatpak sandbox (the manifest exposes exactly `xdg-run/keepassgtk`) and
/// keeps it out of the way of other runtime files.
fn socket_dir() -> std::path::PathBuf {
    runtime_dir()
}

/// Directory that holds runtime sockets and lock files.
///
/// Shared with the browser protocol server, which listens on
/// `browser.sock` next to the main `keepassgtk.sock`.
pub fn runtime_dir() -> std::path::PathBuf {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) => std::path::PathBuf::from(dir).join("keepassgtk"),
        Err(_) => std::path::PathBuf::from("/tmp/keepassgtk"),
    }
}

/// Candidate socket paths, newest location first.
///
/// The second entry is the pre-0.1.0 location, kept so an old app build and a
/// new proxy (or the keyring daemon) still find each other.
pub fn socket_candidates() -> Vec<String> {
    let dir = socket_dir();
    vec![
        dir.join("keepassgtk.sock").to_string_lossy().into_owned(),
        dir.parent()
            .map(|parent| parent.join("keepassgtk.sock").to_string_lossy().into_owned())
            .unwrap_or_else(|| "/tmp/keepassgtk.sock".into()),
    ]
}

fn socket_path() -> String {
    socket_candidates().remove(0)
}

/// Starts the IPC listener on a background thread. Only the primary
/// application instance calls this.
pub fn start_server() {
    thread::spawn(|| {
        let path = socket_path();
        let dir = socket_dir();
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if builder.create(&dir).is_err() {
            return;
        }
        let listener = match bind_listener(&path) {
            Some(listener) => listener,
            None => return,
        };
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                // One thread per client: a slow Secret Service request (or a
                // client that connects and never sends a line) must not block
                // every other IPC call.
                thread::spawn(move || handle_stream(stream));
            }
        }
    });
}

/// Binds the IPC socket without ever stealing it from a live server.
///
/// A previous session (or a crashed process) can leave the socket file behind.
/// Removing it unconditionally would orphan the socket of a running instance,
/// so the file is only replaced when nothing answers on it.
fn bind_listener(path: &str) -> Option<UnixListener> {
    if let Ok(listener) = UnixListener::bind(path) {
        return Some(listener);
    }
    if UnixStream::connect(path).is_ok() {
        return None;
    }
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path).ok()
}

fn handle_stream(mut stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let req: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or(serde_json::json!({}));
    let action = req.get("action").and_then(|v| v.as_str()).unwrap_or("");
    // The Secret Service bridge is opt-in, mirroring KeePassXC. `secret-status`
    // stays reachable so the daemon can distinguish "disabled in settings" from
    // "no database open".
    let secret_enabled = crate::core::config::load().secret_service;
    let secret_disabled = action.starts_with("secret-")
        && action != "secret-status"
        && !secret_enabled;
    if secret_disabled {
        let mut out = serde_json::json!({
            "error": "Secret Service integration is disabled in KeepassGTK"
        })
        .to_string();
        out.push('\n');
        let _ = stream.write_all(out.as_bytes());
        let _ = stream.flush();
        return;
    }
    let response = match action {
        "get-logins" => {
            let url = req.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let entries: Vec<serde_json::Value> = crate::core::db::all_entries()
                .into_iter()
                .filter(|e| !url.is_empty() && (e.url.contains(url) || url.contains(&e.url)))
                .map(|e| serde_json::json!({
                    "title": e.title,
                    "username": e.username,
                    "password": e.password,
                    "url": e.url,
                }))
                .collect();
            serde_json::json!({"entries": entries})
        }
        "ping" => serde_json::json!({"status":"ok"}),
        "unlock" => {
            let password = req
                .get("password")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let requested = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let path = if requested.is_empty() {
                crate::core::config::load().last_database
            } else {
                requested.to_string()
            };
            if path.is_empty() {
                serde_json::json!({"error": "No database configured"})
            } else if crate::core::db::is_open() {
                serde_json::json!({"status": "ok", "path": path})
            } else {
                crate::core::db::mark_background_unlock();
                // A vault the user hides from the recents list must stay
                // hidden even when it is unlocked over IPC.
                let remember = !crate::core::config::load()
                    .hidden_recent_databases
                    .contains(&path);
                match crate::core::db::open_with_options(
                    std::path::PathBuf::from(&path),
                    password,
                    None,
                    remember,
                ) {
                    Ok(()) => serde_json::json!({"status": "ok", "path": path}),
                    Err(e) => {
                        crate::core::db::clear_background_unlock();
                        serde_json::json!({"error": e})
                    }
                }
            }
        }
        "change-password" => {
            let original = req
                .get("original")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let password = req
                .get("password")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match crate::core::db::change_master_password(original, password) {
                Ok(()) => serde_json::json!({"status": "ok"}),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        "secret-status" => serde_json::json!({
            "locked": !crate::core::db::is_open(),
            "enabled": secret_enabled,
            "database": database_identity(),
        }),
        "secret-list" => {
            let attrs = parse_attrs(&req);
            match crate::core::db::secret_list(&attrs) {
                Ok(items) => serde_json::json!({
                    "items": items.iter().map(secret_json).collect::<Vec<_>>(),
                    "database": database_identity(),
                }),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        "secret-get" => {
            let path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
            match crate::core::db::secret_get(path) {
                Ok(item) => secret_json(&item),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        "secret-store" => {
            let label = req.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let content_type = req
                .get("content_type")
                .and_then(|v| v.as_str())
                .unwrap_or("text/plain");
            let replace = req.get("replace").and_then(|v| v.as_bool()).unwrap_or(false);
            let attrs = parse_attrs(&req);
            let value = req
                .get("value")
                .and_then(|v| v.as_str())
                .and_then(|s| base64::decode(s).ok())
                .unwrap_or_default();
            match crate::core::db::secret_store(label, &attrs, &value, content_type, replace) {
                Ok(path) => serde_json::json!({"path": path}),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        "secret-update" => {
            let path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let label = req.get("label").and_then(|v| v.as_str());
            let attrs = if req.get("attributes").is_some() {
                Some(parse_attrs(&req))
            } else {
                None
            };
            let value = req.get("value").and_then(|v| v.as_str()).map(|s| {
                base64::decode(s).unwrap_or_default()
            });
            let content_type = req.get("content_type").and_then(|v| v.as_str());
            match crate::core::db::secret_update(
                path,
                label,
                attrs.as_ref(),
                value.as_deref(),
                content_type,
            ) {
                Ok(()) => serde_json::json!({"ok": true}),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        "secret-delete" => {
            let path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
            match crate::core::db::secret_delete(path) {
                Ok(()) => serde_json::json!({"ok": true}),
                Err(e) => serde_json::json!({"error": e}),
            }
        }
        _ => serde_json::json!({"error":"unknown action"}),
    };
    let mut out = response.to_string();
    out.push('\n');
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.flush();
}

fn database_identity() -> String {
    crate::core::db::path()
        .map(|p| p.display().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| crate::core::config::load().last_database)
}

fn parse_attrs(req: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
    req.get("attributes")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn secret_json(item: &crate::core::db::SecretInfo) -> serde_json::Value {
    serde_json::json!({
        "path": item.path,
        "uuid": item.uuid,
        "label": item.label,
        "attributes": item.attributes,
        "content_type": item.content_type,
        "value": base64::encode(&item.value),
    })
}

/// Path of the public IPC socket, for diagnostics and for other components.
pub fn socket_path_public() -> String {
    socket_path()
}
