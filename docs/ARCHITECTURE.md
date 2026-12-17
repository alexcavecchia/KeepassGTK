# Architecture

KeepassGTK is a single-process GTK4/LibAdwaita application. There is no async
runtime: everything runs on the GLib main loop, long operations are split across
idle/timeout callbacks, and the database is guarded by a global mutex.

## Entry point and lifecycle

`src/main.rs`:

1. Reads `--minimized` before GTK sees the arguments. A background start
   (autostart or keyring daemon) returns immediately when an instance already
   owns the application bus name, so it cannot pop the running window.
2. Handles `--help`/`--version` (`src/cli/mod.rs`).
3. Initializes gettext (`src/i18n.rs`), libadwaita and the autostart entry.
4. Builds the `adw::Application` (`src/gui/app.rs`) and runs it.

`gui/app.rs` owns the `GApplication` signals:

- `startup` binds the IPC and browser sockets, so only the primary instance
  listens.
- `activate` forwards to the `win.app_foreground` action, which enforces the UI
  lock and presents the window. This is the path used by the dock icon, a
  second launch and D-Bus activation.
- `shutdown`/quit handling, background (tray) mode and the start-minimized
  logic.

## User interface

| Module | Responsibility |
| --- | --- |
| `gui/window.rs` | Main window, header bar, view stack (`welcome`, `unlock`, `main`, `ui_lock`), menus/actions, group tree, entry list, search, group/entry operations, UI-lock enforcement, window title. |
| `gui/entry_editor.rs` | Entry editor: fields, custom fields, attachments, tags, expiry, history. |
| `gui/database_settings.rs` | Database metadata, recycle bin, encryption settings. |
| `gui/preferences.rs` | Application preferences (appearance, startup, security, browser, Secret Service, auto-type, SSH agent, UI lock). |
| `gui/generator.rs` | Password/passphrase generator page. |
| `gui/totp.rs` | TOTP live-code dialog with QR and countdown, setup dialog, TOTP overview page, export menu. |
| `gui/totp_import.rs` | Import association dialog, similarity scoring, manual entry picker, batch application with progress bar. |
| `gui/favicon.rs` | Embedded favicon download page with background work and cancel. |
| `gui/page.rs` | Shared shell for embedded tool pages (`shell` and `shell_with_actions`). |
| `gui/quick.rs` | D-Bus interface (`io.github.keepassgtk.KeepassGTK.Quick`) used by the GNOME Shell extension. |
| `gui/tray.rs` | StatusNotifierItem/legacy tray icon. |
| `gui/statistics.rs` | Database statistics, health check, passkey and browser statistics. |
| `gui/passkey_prompt.rs` | Confirmation dialog for WebAuthn registration/sign-in. |
| `gui/style.rs` | CSS providers, including the generated TOTP countdown colors. |
| `gui/clipboard.rs` | Clipboard copy with automatic clearing. |

Embedded tools (password generator, TOTP, favicons) replace the content of the
main view stack instead of opening new windows. `gui/page.rs` provides the
common header and optional extra header buttons; the favicon page uses that to
add a **Cancel** button while downloads run.

## Core

| Module | Responsibility |
| --- | --- |
| `core/db.rs` | Global `Mutex<Option<DbHandle>>`, KDBX open/save, group/entry CRUD, search, attachments, history, recycle bin, TOTP accessors. |
| `core/config.rs` | JSON configuration (`$XDG_CONFIG_HOME/keepassgtk/config.json`), defaults, autostart synchronization, PBKDF2 UI-lock secret. |
| `core/totp.rs` | `TotpConfig`: parsing (URI, KeePass legacy, KeePass2 `TimeOtp-*`, Base32), validation, code generation, Steam encoding, URI serialization. |
| `core/ipc.rs` | Unix socket protocol shared by the app, `keepassgtk-proxy` and the keyring bridge. |
| `core/desktop.rs` | Desktop detection (GNOME/KDE), used by the tray/extension logic. |
| `core/password_rules.rs` | Password quality rules (`KPGTK_PASSWORD_RULES`). |
| `core/simple_icons.rs` | Simple Icons and Font Awesome lookup/cache for entry icons. |
| `core/mod.rs` | Module re-exports. |

### Database state

`core::db::cell()` returns the process-wide `Mutex<Option<DbHandle>>`. A
`DbHandle` holds the parsed `keepass` database, its path, key material and
metadata. Every public `db::*` function locks the mutex once; **never call one
`db::*` function from inside another while the guard is held** (the mutex is not
reentrant and the process would deadlock). UI code calls `db::*` from the main
thread and receives plain values (`EntryInfo`, `GroupInfo`, `Vec<...>`).

`db::writable()` rejects mutations on read-only handles (KDBX 2/3). Saving is
performed by `db::save()`, which re-encodes KDBX 4. Batch operations (such as
TOTP import) use the `*_in_memory` variants and save once at the end, because
encrypting a large database per item is quadratic.

### TOTP storage

The canonical location is the entry attribute `otp`, holding an
`otpauth://totp/...` URI (or a legacy-compatible value when imported from
KeePass). Writing a token removes the legacy `TOTP Seed`, `TOTP Settings` and
`TimeOtp-*` attributes. `db::entry_totp_config`, `db::totp_config_for_uuid`,
`db::totp_for_uuid`, `db::set_entry_otp` and `db::totp_entries` are the public
API; `totp_entries()` returns entries sorted case-insensitively by title and
then username.

## Import/export formats

`format/` contains one module per family:

- `csv.rs` — generic CSV import/export, KeePassXC column mapping.
- `bitwarden.rs`, `keepass1.rs`, `onepassword.rs`, `opvault.rs` — third-party
  database imports. OPVault is a stub.
- `html.rs` — HTML export.
- `totp.rs` — TOTP import/export for all supported authenticator apps (see the
  user guide) and detection of encrypted backups.

Parsers return validation errors instead of silently importing partial data.
The TOTP importer is unit-tested against representative files for every
supported format.

## Browser integration and passkeys

- `bin/keepassgtk-proxy.rs` is the native messaging host. It reads
  length-prefixed JSON from stdin, connects to
  `$XDG_RUNTIME_DIR/keepassgtk/browser.sock`, writes the response to stdout and
  exits.
- `browser.rs` implements the protocol on the application side: association,
  login lookup, password retrieval, TOTP, passkey calls, statistics. Requests
  are handled on the main loop so the database mutex is never held across a
  dialog.
- `passkeys.rs` implements a WebAuthn authenticator (ES256/P-256). Credentials
  are stored as entries with the `KPEX_PASSKEY_*` attributes used by KeePassXC
  (credential id, user handle, private key, RP id, sign counter, discoverable
  flag). Registration and sign-in block on a condvar until
  `gui/passkey_prompt.rs` calls `answer_prompt`, which is why the prompt is
  scheduled with `glib::idle_add_local_once` instead of being opened inside the
  socket callback.
- `crypto/sodium.rs` wraps libsodium for the browser protocol. The library is
  opened with `dlopen` (`libsodium.so.26`, `.so.23`, `.so`, `.so.18` are tried)
  so the application still starts, with browser integration disabled, on
  systems where it is missing or has a different SONAME.

## Other modules

- `autotype/mod.rs` — types sequences into the focused window with `xdotool`.
- `sshagent/mod.rs` — SSH agent socket and `ssh-add` integration.
- `i18n.rs` — gettext initialization plus `tr`/`tr_fmt` wrappers. The source
  language is American English.
- `icons.rs` — icon name helpers and icon theme handling.
- `keys/`, `networking/`, `qrcode/`, `streams/` — small modules; `qrcode` is
  served by the vendored `third_party/qrcode` crate, the others are minimal
  placeholders for future work.

## Threading rules

- All GTK objects are created and mutated on the main thread.
- The database mutex is held only for the duration of a single `db::*` call.
- Long loops (imports, favicon downloads) run in `glib::idle_add_local` chunks
  and update widgets between chunks, keeping the window responsive and the
  progress bar moving.
- Background unlocks from the Secret Service or the browser use
  `take_background_unlock()`; when a UI lock PIN is configured they show the
  lock page instead of revealing the database.

## Packaging

`scripts/package-common.sh` defines the installed file set; the `build-*.sh`
scripts add format metadata and compression. See
[PACKAGING.md](PACKAGING.md).
