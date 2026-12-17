# Packaging guide

KeepassGTK ships five package formats. All of them are produced by scripts in
`scripts/` and install the same payload:

```
/usr/bin/keepassgtk
/usr/bin/keepassgtk-proxy
/usr/share/applications/io.github.keepassgtk.KeepassGTK.desktop
/usr/share/dbus-1/services/io.github.keepassgtk.KeepassGTK.service
/usr/share/metainfo/io.github.keepassgtk.KeepassGTK.metainfo.xml
/usr/share/icons/hicolor/{256x256,scalable,symbolic}/...
/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io/
/usr/share/licenses/keepassgtk/LICENSE
/usr/share/locale/<lang>/LC_MESSAGES/keepassgtk.mo   (translated catalogs only)
```

The payload is defined once in `scripts/package-common.sh`
(`stage_installation`). The format-specific scripts only add their metadata and
compression.

To build all formats sequentially, run `./scripts/build-all.sh` (or list the
formats, for example `./scripts/build-all.sh deb rpm`).

## Requirements

| Tool | Package (Debian) | Package (Fedora) | Used by |
| --- | --- | --- | --- |
| `cargo`, `rustc` | `cargo` | `rust`, `cargo` | all |
| `msgfmt` | `gettext` | `gettext` | all |
| `dpkg-deb`, `dpkg-shlibdeps` | `dpkg-dev` | — | `.deb` |
| `rpmbuild` | `rpm` | `rpm-build` | `.rpm` |
| `bsdtar` | `libarchive-tools` | `libarchive` | Arch, Flatpak |
| `zstd` | `zstd` | `zstd` | Arch |
| `flatpak`, `flatpak-builder` | `flatpak`, `flatpak-builder` | same | Flatpak |
| `eu-strip`, `eu-elfcompress` | `elfutils` | `elfutils` | Flatpak (debuginfo stripping) |
| `curl` | `curl` | `curl` | AppImage tool download, favicons |
| GTK4 headers | `libgtk-4-dev` | `gtk4-devel` | AppImage (linuxdeploy GTK plugin) |

Build the release binary first; every script also runs `cargo build --release`
itself, so a previous build only makes it faster.

## Debian/Ubuntu — `build-deb.sh`

```sh
./scripts/build-deb.sh
sudo apt install ./target/keepassgtk_0.1.0_amd64.deb
```

Runtime dependencies are derived from the ELF headers with `dpkg-shlibdeps`;
`libsodium23` and `curl` are appended explicitly because they are loaded
dynamically or executed at runtime. The Ubuntu 24.04 `t64` rename of glib is
handled by accepting both package names. Translations are compiled with
`msgfmt` and only catalogs with real translations are installed.

## Fedora/RHEL — `build-rpm.sh`

```sh
./scripts/build-rpm.sh
sudo dnf install ./target/keepassgtk-0.1.0-1.x86_64.rpm
```

The spec lives in `packaging/rpm/keepassgtk.spec`. `rpmbuild` generates the
runtime dependencies from the ELF headers automatically; `hicolor-icon-theme`
and `curl` are declared explicitly. The spec is driven by
`scripts/build-rpm.sh`, which passes `_stage_dir`, `app_version` and
`app_arch` as macros, so it does not need a source tarball.

`debug_package` is disabled and build-id links are skipped, because the package
installs a pre-built binary rather than compiling inside the RPM build root.

## Arch Linux — `build-arch.sh`

```sh
./scripts/build-arch.sh
sudo pacman -U target/keepassgtk-0.1.0-1-x86_64.pkg.tar.zst
```

The script assembles a makepkg-compatible archive directly: a `.PKGINFO` with
the package metadata, a gzip-compressed `.MTREE` with checksums for
`pacman -Qkk`, and the payload compressed with zstd. This works on any
distribution with `bsdtar` and `zstd`, not only on Arch.

Arch users who prefer rebuilding from source can use
`packaging/arch/PKGBUILD` with `makepkg` instead:

```sh
cd packaging/arch
# place keepassgtk-0.1.0.tar.gz next to the PKGBUILD
makepkg -si
```

The PKGBUILD builds with the vendored crates (`--offline --frozen`) and installs
the same files as the script.

## Flatpak — `build-flatpak.sh`

```sh
./scripts/build-flatpak.sh
flatpak install --user target/keepassgtk.flatpak
```

The manifest is `packaging/flatpak/io.github.keepassgtk.KeepassGTK.yml`:

- Runtime `org.gnome.Platform//49`, SDK `org.gnome.Sdk//49`. The SDK already
  contains a Rust toolchain in `/usr/lib/sdk/rust-stable` (rustc and cargo), so
  no extra SDK extension is needed. Install the runtime and SDK before
  building:
  `flatpak install flathub org.gnome.Platform//49 org.gnome.Sdk//49`.
- `libsodium` is built as a module because the GNOME SDK does not ship it. The
  application opens it with `dlopen`, so it is a runtime dependency only.
- `flatpak-builder` strips binaries with the host `eu-strip` when
  `--disable-rofiles-fuse` is used; install `elfutils` on the build machine.
- The source is an archive (`target/keepassgtk-src.tar.gz`) created by the
  script. A directory source would feed `target/` (build artifacts) to
  flatpak-builder, which can be tens of gigabytes.
- `--filesystem=home` is required for the GTK file chooser to see KeePass
  databases; `--filesystem=xdg-run/keepassgtk:create` shares the IPC socket
  with the host.
- Both D-Bus names are owned: the application ID (single instance/D-Bus
  activation) and `.Quick` (GNOME Shell extension).
- The build uses `--disable-rofiles-fuse`, so it also works in sandboxes where
  FUSE mounts are not permitted.

`build.rs` compiles the translations inside the sandbox and `post-install`
copies them to `/app/share/locale`.

## AppImage — `build-appimage.sh`

```sh
./scripts/build-appimage.sh
./target/KeepassGTK-0.1.0-x86_64.AppImage
```

The script stages the payload in `target/AppDir`, downloads
`linuxdeploy`, `appimagetool` and the linuxdeploy GTK plugin into
`target/appimage-tools` (only on first use), bundles GTK4/libadwaita and their
transitive dependencies, and packs the result. `APPIMAGE_EXTRACT_AND_RUN=1`
lets the helper AppImages run without FUSE.

The AppImage is self-contained for the GUI stack. libsodium is copied from the
build host into `usr/lib` (the application loads it with `dlopen`), so the
browser protocol works as long as the host has no conflicting copy. Browser
integration itself is not available in the AppImage because native messaging
manifests require absolute paths outside the bundle; use a native package for
the browser extension.

## Native messaging manifests

The `keepassgtk-proxy` binary is included in every package, but the browser
manifests are installed by the separate `keepassgtk-browser` package. To install
them manually, use `scripts/install-browser-host.sh` or copy
`data/native-messaging/io.github.keepassgtk.browser.json` to
`~/.mozilla/native-messaging-hosts/` (Firefox) or
`~/.config/google-chrome/NativeMessagingHosts/` (Chromium).

## Verifying a build

```sh
# Debian
dpkg-deb -I target/keepassgtk_*.deb
dpkg-deb -c target/keepassgtk_*.deb | head

# RPM
rpm -qip target/keepassgtk-*.rpm
rpm -qpl target/keepassgtk-*.rpm

# Arch
bsdtar -tf target/keepassgtk-*.pkg.tar.zst
bsdtar -xOf target/keepassgtk-*.pkg.tar.zst .PKGINFO

# Flatpak
flatpak build-import-bundle --help   # or install and run the app
flatpak run io.github.keepassgtk.KeepassGTK

# AppImage
./target/KeepassGTK-*.AppImage --version
```

## Versioning

The version comes from `Cargo.toml` (`version = "..."`) and is read by every
script. Bump it there once; the `.deb`, `.rpm`, Arch package and AppImage file
names follow automatically. The Flatpak manifest does not hard-code the
version; flatpak-builder uses the app ID and the sources.
