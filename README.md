# KeepassGTK

Password manager written in Rust with a GTK4/LibAdwaita interface. It is an
incremental port of KeePassXC: it opens KeePass 2 databases (KDBX 4), manages
groups, entries, attachments and TOTP tokens, and integrates with browsers,
passkeys, the Secret Service and GNOME.

- **User guide:** [docs/USAGE.md](docs/USAGE.md)
- **Packaging guide:** [docs/PACKAGING.md](docs/PACKAGING.md)
- **Architecture and module map:** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **Translations:** [docs/TRANSLATIONS.md](docs/TRANSLATIONS.md)

## Features

- KDBX 4 open/create/save (KDBX 2/3 databases open read-only).
- Groups and entries with custom fields, attachments and history.
- Password generator (charset, length, diceware word list).
- TOTP: standard and Steam encoders, SHA-1/256/512, 1–10 digits and custom
  periods. Tokens can be configured per entry and viewed in a live dialog with
  a QR code and a countdown bar that goes from green to red.
- TOTP import from Aegis (JSON/HTML), Google Authenticator migration links,
  andOTP/FreeOTP+, Bitwarden, 2FAS, Proton Authenticator, Steam maFile, Duo,
  Authy, Stratum/Authenticator Pro, Battle.net, FreeOTP XML and TOTP
  Authenticator backups; export to Aegis JSON/HTML, plain `otpauth://` URIs and
  a Google Authenticator migration QR. Imports can be associated with existing
  entries or create a dedicated entry per token.
- CSV, Bitwarden, KeePass 1 and 1Password CSV import; CSV and HTML export.
- Browser integration (Firefox and Chromium) through a native messaging host,
  including KeePassXC-compatible passkeys (WebAuthn, ES256/P-256).
- Secret Service provider (GNOME Keyring compatible) and
  `org.freedesktop.impl.portal.Secret` backend.
- SSH agent integration, KeeShare export, auto-type through `xdotool`.
- Optional UI lock with a PIN, enforced whenever the window is brought to the
  foreground (tray, dock, Quick Settings or a second launch).
- GNOME Shell extension that mirrors the tray icon and adds a Quick Settings
  button to lock/unlock or open the window.
- Gettext localization (see [docs/TRANSLATIONS.md](docs/TRANSLATIONS.md)).

## Requirements

- Rust 1.75 or newer (edition 2021) and Cargo.
- GTK 4.10+ and libadwaita 1.4+ development packages.
- `libsodium` at runtime (browser integration/passkeys; it is loaded with
  `dlopen`, so no development package is needed to build) and `curl` (favicon
  downloads).
- `gettext` (`msgfmt`) to compile the translations at build time.
- Optional: `xdotool` for auto-type, `flatpak-builder`/`rpmbuild`/`bsdtar` +
  `zstd` for the corresponding packages.

On Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
    libsodium23 curl gettext
```

On Fedora:

```sh
sudo dnf install gcc pkg-config gtk4-devel libadwaita-devel libsodium \
    curl gettext
```

## Build and run

```sh
cargo build --release
./target/release/keepassgtk
```

The build is reproducible offline: all crates (including the vendored `qrcode`
crate in `third_party/`) are present in `vendor/` and `.cargo/config.toml`
redirects crates.io to that directory. `build.rs` compiles the non-empty
gettext catalogs into `target/release/locale`.

## Packaging

All package scripts share the same payload definition
(`scripts/package-common.sh`), so every format installs the same binaries,
desktop entry, icons, D-Bus service, GNOME Shell extension and translations.

| Command | Output | Requirements |
| --- | --- | --- |
| `./scripts/build-deb.sh` | `target/keepassgtk_<version>_<arch>.deb` | `dpkg-deb`, `dpkg-shlibdeps`, `msgfmt` |
| `./scripts/build-rpm.sh` | `target/keepassgtk-<version>-1.<arch>.rpm` | `rpmbuild` (rpm-build), `msgfmt` |
| `./scripts/build-arch.sh` | `target/keepassgtk-<version>-1-<arch>.pkg.tar.zst` | `bsdtar`, `zstd`, `msgfmt` |
| `./scripts/build-flatpak.sh` | `target/keepassgtk.flatpak` | `flatpak`, `flatpak-builder`, GNOME 49 SDK (ships Rust), `elfutils` |
| `./scripts/build-appimage.sh` | `target/KeepassGTK-<version>-<arch>.AppImage` | `curl`, GTK4 headers, `msgfmt` |

Build every format in one go with `./scripts/build-all.sh`, or pass the formats
to build (`./scripts/build-all.sh deb rpm`). See
[docs/PACKAGING.md](docs/PACKAGING.md) for installation instructions, dependency
notes and the Flatpak/AppImage specifics.

## Notes

- KDBX 2/3 databases are opened **read-only**: the backend only re-encodes
  KDBX 4, so the window shows a toast and refuses to save. Convert them in
  KeePassXC ("Database > Change Database Format") first.
- The Secret Service bridge (`keepassgtk-gnome-keyring`) is opt-in through the
  *Secret Service* setting and also implements the
  `org.freedesktop.impl.portal.Secret` xdg-desktop-portal backend. The
  *Secret Service → Authorization* tab can restrict access to a whitelist of
  executables (full paths or program names); Secret Service requests never
  open the KeepassGTK window, so the database must be unlocked at login by
  `pam_keepassgtk.so` or manually in the app.
- Starting the app with `--minimized` (autostart, or spawned by the keyring
  daemon) keeps the window hidden in the tray. A normal launch, a tray click
  or the Quick Settings button presents it.
- Other tools talk to a running instance through the Unix socket
  `$XDG_RUNTIME_DIR/keepassgtk/keepassgtk.sock`. The Flatpak manifest shares
  that directory with the host (`xdg-run/keepassgtk`).
- UI lock is enforced on foreground access, not on a timer: reopening the
  window from the tray, dock, Quick Settings or a second launch asks for the
  PIN again. Unlocks performed in the background (Secret Service or browser)
  keep the interface on the lock page.
- Configuration lives in `$XDG_CONFIG_HOME/keepassgtk/config.json` (or
  `~/.config/keepassgtk/config.json`).

## Browser integration

The **KeepassGTK-Browser** extension (a fork of KeePassXC-Browser whose
native messaging host is `io.github.keepassgtk.browser`) ships in the separate
`keepassgtk-browser` package. This package provides the `keepassgtk-proxy`
native host the extension talks to:

| Path | Purpose |
| --- | --- |
| `/usr/bin/keepassgtk-proxy` | Native messaging host (installed by this package) |
| `/usr/share/keepassgtk/browser-extension/*.xpi` | Firefox build, from `keepassgtk-browser` |
| `/usr/lib/mozilla/native-messaging-hosts/io.github.keepassgtk.browser.json` | Firefox native host manifest, from `keepassgtk-browser` |

Build the browser package from `../keepassgtk-browser`:

```sh
cd ../keepassgtk-browser && ./scripts/build-deb.sh
```

- **Firefox ESR** force-installs the extension on the next start through
  `distribution/policies.json` (installed by `keepassgtk-browser`).
  The XPI is not signed, so this relies on the policy setting
  `xpinstall.signatures.required=false`, which only works on ESR/Developer
  Edition. Firefox release builds need an AMO-signed XPI or a temporary load
  via `about:debugging` → *Load Temporary Add-on*.
- **Chrome/Chromium** installs the signed CRX from the external-extension
  directory. The extension ID is pinned to
  `bfnljbmbmdmlghpfjilicdcapghegmok` by `manifest.key`.
- The application must be running with *Browser Integration* enabled
  (Preferences → Browser Integration, on by default). The native host forwards
  requests to `$XDG_RUNTIME_DIR/keepassgtk/browser.sock`.
- Passkeys (WebAuthn) are supported: registration and sign-in use ES256/P-256
  credentials, are only created after a confirmation dialog, and are stored as
  ordinary entries with the `KPEX_PASSKEY_*` attributes (default group
  *KeepassGTK-Browser Passkeys*), which KeePassXC can also read.

## Roadmap (incremental port of KeePassXC)

- [x] Database open/create/save (KDBX4)
- [x] Groups and entries management
- [x] Search
- [x] Password generator
- [x] CSV import/export
- [x] TOTP
- [x] Attachments (custom data)
- [x] Auto-type (xdotool)
- [x] Browser native messaging host (keepassgtk-proxy + IPC socket)
- [x] Browser extension for Firefox and Chrome/Chromium (KeePassXC-Browser fork)
- [x] Browser passkeys (WebAuthn, ES256/P-256)
- [x] SSH agent (ssh-add integration)
- [x] KeeShare export
- [x] Database settings and metadata
- [x] Application settings (theme, auto-save, password length)
- [x] CLI (help/version)
- [x] Bitwarden import
- [x] KeePass1 import
- [x] 1Password CSV import
- [ ] OPVault import (not yet implemented)
- [ ] KDBX3 save (backend limitation)
- [x] GNOME Quick Settings button (GNOME Shell extension
  `keepassgtk@keepassgtk.github.io`, installed for all users by the `.deb` in
  `/usr/share/gnome-shell/extensions`)
  - shows whether KeepassGTK is closed, locked or unlocked (icon + subtitle)
  - draws the same symbolic icon as the legacy tray (`changes-allow-symbolic`
    when unlocked, `changes-prevent-symbolic` when locked) in the GNOME
    **System Status Area**, and hides it when the application is not running
  - locks the database, opens the unlock screen and brings the window forward
  - launches the application when it is closed (and shows the unlock window even
    if the app is configured to start minimized)
  - talks to the running app over D-Bus
    (`io.github.keepassgtk.KeepassGTK.Quick`), so no extra daemon is needed
  - enabling it later no longer needs a KeepassGTK restart: the app checks the
    extension state and drops the legacy tray icon as soon as it is active
  - enable it once with `gnome-extensions enable keepassgtk@keepassgtk.github.io`
    (or the *Extensions* app); GNOME Shell must be restarted to notice a
    system-wide extension installed after login
  - reference: <https://gjs.guide/extensions/topics/quick-settings.html>

On GNOME (and only there) the legacy StatusNotifierItem tray is not registered
while the extension is active, so a single icon is shown in the System Status
Area. On any other desktop the legacy tray icon is used. If GNOME is detected
but the extension is disabled, the legacy tray is kept as a fallback until the
extension is enabled. With the default *keep in background* option the
application keeps running when the window is closed, so it can be reopened
from the status icon or by launching it again. GNOME's *Background Apps* list
is filled by xdg-desktop-portal from Flatpak instances only: the Flatpak build
appears there, while a native `.deb` installation keeps running in the
background without being listed.

## License

LGPL-2.1-or-later. See [LICENSE](LICENSE).
