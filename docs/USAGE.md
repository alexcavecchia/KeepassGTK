# KeepassGTK user guide

This guide describes the day-to-day use of KeepassGTK. For build and packaging
instructions see the [README](../README.md) and
[PACKAGING.md](PACKAGING.md); for the internal structure see
[ARCHITECTURE.md](ARCHITECTURE.md).

## First start

1. Run `keepassgtk` (or launch **KeepassGTK** from the application grid).
2. Choose **Create a new database** or open an existing `.kdbx` file.
3. Pick a master password and, optionally, a key file. The key file is required
   in addition to the password, exactly like in KeePassXC.
4. KeepassGTK remembers the last database and can reopen it automatically on the
   next start (**Preferences → General → Load previous databases**).

Databases in KDBX 2/3 format are opened **read-only**. Convert them first in
KeePassXC with *Database → Change Database Format*; KeepassGTK only re-encodes
KDBX 4 when saving.

## Groups and entries

- The left pane shows the group tree and the recycle bin; the right pane lists
  the entries of the selected group.
- **New Entry**, **New Group** and the context menu create, rename, duplicate,
  move and delete items. Deleted entries go to the recycle bin and can be
  restored from there.
- Groups can be renamed inline: double-click the name in the header.
- Entries support custom fields, attachments, tags, expiry dates and history.
  The entry editor uses Adwaita boxed lists for these sections.
- The window title shows only the selected entry name, never the group path.
- **Search** filters by title, username, URL and notes. The result list keeps
  the group of each hit visible.

## Password generator

**Tools → Password Generator** opens an embedded page (it does not open a new
window). It generates passwords from a configurable character set and length or
diceware passphrases from the bundled EFF word list. The generated value can be
copied or used directly when creating an entry.

## TOTP (two-factor codes)

### Setting up a token

Open an entry and choose **TOTP → Configure TOTP** in the entry menu. You can
paste an `otpauth://totp/...` URI, a Base32 secret or a legacy KeePass TOTP
setting; KeepassGTK also accepts Steam tokens. Supported parameters:

| Parameter | Values |
| --- | --- |
| Encoder | standard TOTP, Steam |
| Algorithm | SHA-1, SHA-256, SHA-512 |
| Digits | 1–10 |
| Period | any number of seconds (default 30) |

The token is stored in the canonical `otp` attribute of the entry. Legacy
`TOTP Seed`/`TOTP Settings` and `TimeOtp-*` attributes are removed when the
token is written, so KeePassXC and KeepassGTK always agree.

**TOTP → Show TOTP** opens a live dialog with the current code, a QR code for
the token URI and a countdown bar. The bar interpolates the GNOME HIG palette
from green (fresh code) through yellow and orange to red (about to expire).

**TOTP → Copy TOTP** copies the current code to the clipboard.

### Importing tokens

**Tools → TOTP → Import TOTP** (also available in **TOTP → Import TOTP**)
accepts the export formats of the common authenticator apps:

- Aegis (plain JSON and HTML export)
- Google Authenticator migration link (`otpauth-migration://offline?data=...`)
- andOTP / FreeOTP+ JSON
- Bitwarden JSON
- bare Base32 secrets and plain `otpauth://` URI lists
- 2FAS, Proton Authenticator
- Steam `maFile` files
- Duo, Authy (`authy-export` JSON and Authy preferences XML)
- Stratum / Authenticator Pro
- Battle.net
- FreeOTP XML
- TOTP Authenticator AES-CBC backups

Encrypted backups (Aegis, 2FAS, Ente, FreeOTP+, Authy, Stratum) and Microsoft
Authenticator SQLite files cannot be decrypted by this build; KeepassGTK shows a
clear error instead of importing garbage.

After parsing, the import dialog lists every token and proposes existing entries
with a similarity score. For each token you can:

- accept the suggested entry (the token is written into it),
- search and choose another entry,
- create a new entry that contains only the token, or
- skip the token.

Nothing is written until **Import** is pressed. The import runs token by token
with a progress bar and saves the database once at the end, then shows a toast
with the number of imported tokens.

### Exporting tokens

**TOTP → Export TOTP** writes all tokens as:

- Aegis JSON (compatible with Aegis' *Import from file*),
- Aegis HTML,
- a plain list of `otpauth://` URIs,
- a Google Authenticator migration QR code.

## Favicons

**Tools → Download All Favicons** downloads site icons for entries that have a
URL and stores them as entry icons. The page stays scrollable and shows a
progress bar plus a **Cancel** button in the header while the download runs.
Favicons are fetched with `curl`; offline systems keep the existing icons.

## Browser integration and passkeys

Install the browser extension and enable **Preferences → Browser Integration**.
The `keepassgtk-proxy` native messaging host forwards requests from Firefox or
Chromium to the running application through
`$XDG_RUNTIME_DIR/keepassgtk/browser.sock`.

Passkeys (WebAuthn) are stored as regular entries with the
`KPEX_PASSKEY_*` attributes, in the *KeepassGTK-Browser Passkeys* group by
default. KeePassXC can read them and vice versa. Registration and sign-in always
require confirmation in KeepassGTK. See the README for extension installation
details.

## UI lock

**Preferences → Security → UI Lock** stores a PIN (PBKDF2-SHA-256, 200 000
rounds) in the configuration file. When a PIN is configured:

- the window is locked when the database is opened,
- every time the window is brought back to the foreground — tray icon, dock,
  Quick Settings button or a second launch — the lock page is shown before the
  database contents,
- background unlocks (Secret Service or browser requests) leave the interface
  locked,
- optional idle locking and locking when the window is hidden can be enabled
  separately.

The database password is still required to unlock a database; the UI lock only
protects an already open database from being read by someone at the keyboard.

## Secret Service provider

With **Preferences → Secret Service** enabled, KeepassGTK exposes the
`org.freedesktop.secrets` interface so GNOME applications and
`secret-tool` can store and retrieve secrets. The *Authorization* tab restricts
access to a whitelist of executables. KeepassGTK also implements the
`org.freedesktop.impl.portal.Secret` portal backend. Secret Service requests
never open the window; the database must be unlocked at login (for example by
`pam_keepassgtk.so`) or manually.

## Auto-type

**Entry menu → Perform Auto-Type** types the configured sequence into the
previously focused window using `xdotool`. The default sequence is
`{USERNAME}{TAB}{PASSWORD}{ENTER}`; placeholders such as `{TOTP}` are expanded.
Auto-type can be delayed, hidden from expired entries and configured to re-lock
the database afterwards.

## Command line

```
keepassgtk [OPTIONS]

  -h, --help       Show help
  -V, --version    Show version
      --minimized  Start with the window hidden in the system tray
```

`--minimized` is used by the autostart entry and by the keyring daemon. A normal
launch, a tray click or the Quick Settings button presents the window.

## Configuration

Settings are stored in `$XDG_CONFIG_HOME/keepassgtk/config.json`
(`~/.config/keepassgtk/config.json` by default). The file is created with
defaults on first start and is safe to edit while the application is closed.
Unknown or missing keys fall back to defaults. The UI lock hash and salt live in
`ui_lock_hash` and `ui_lock_salt`; never copy them between machines.

## Troubleshooting

- **The window does not appear after launching.** Another instance may be
  running in the background. Use the tray icon, the GNOME Quick Settings
  button, or launch the application again (single-instance mode forwards the
  activation to the running process).
- **A KDBX 3 database cannot be saved.** Convert it to KDBX 4 in KeePassXC.
- **Favicons are not downloaded.** Install `curl` and check the network; the
  Flatpak build uses the host's network but runs its own `curl`.
- **The GNOME extension is not listed.** Log out and back in after installing
  the package, then enable it in the *Extensions* app.
