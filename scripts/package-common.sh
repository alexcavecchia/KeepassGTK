#!/usr/bin/env bash
# Shared helpers for the distribution packaging scripts.
#
# Every `build-*.sh` script in this directory sources this file to obtain the
# project metadata and an installation staging tree with the release binaries,
# desktop entry, icons, D-Bus service, GNOME Shell extension and compiled
# gettext catalogs. Keeping the payload definition in a single place guarantees
# that the .deb, .rpm, .pkg.tar.zst, Flatpak and AppImage packages ship the same
# files.
#
# The caller is expected to enable `set -euo pipefail` before sourcing.

# Absolute path of the repository root (the directory that contains Cargo.toml).
PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

APP_ID="io.github.keepassgtk.KeepassGTK"
APP_NAME="keepassgtk"
APP_SUMMARY="Password manager"
APP_DESCRIPTION="A Rust port of KeePassXC with a LibAdwaita interface."
APP_URL="https://github.com/keepassgtk/keepassgtk"
APP_MAINTAINER="KeepassGTK Developers <dev@keepassgtk>"
APP_LICENSE="LGPL-2.1-or-later"

GNOME_EXTENSION_DIR="gnome-extension/keepassgtk@keepassgtk.github.io"

# project_version prints the version declared in Cargo.toml.
project_version() {
    sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "${PROJECT_ROOT}/Cargo.toml" | head -1
}

# build_release compiles the optimized binaries used by every package.
build_release() {
    cargo build --release
}

# compile_locales packs the catalogs that actually contain translations into
# <stage>/usr/share/locale. Empty catalogs stay in the source tree as
# translation templates and are not installed.
compile_locales() {
    local stage="$1"
    if ! command -v msgfmt >/dev/null 2>&1; then
        echo "msgfmt not found; packing without translations" >&2
        return 0
    fi
    local po lang locdir
    for po in "${PROJECT_ROOT}"/po/*.po; do
        [ -f "$po" ] || continue
        lang="$(basename "$po" .po)"
        if ! grep -q '^msgstr "[^"]' "$po"; then
            continue
        fi
        locdir="${stage}/usr/share/locale/${lang}/LC_MESSAGES"
        mkdir -p "$locdir"
        msgfmt --check -o "${locdir}/keepassgtk.mo" "$po"
    done
}

# stage_installation populates a root directory with the filesystem layout that
# native packages install under "/". The optional second argument selects the
# binary directory relative to the stage root (default: usr/bin).
stage_installation() {
    local stage="$1"
    local bindir="${2:-usr/bin}"

    install -Dm755 "${PROJECT_ROOT}/target/release/keepassgtk" "${stage}/${bindir}/keepassgtk"
    install -Dm755 "${PROJECT_ROOT}/target/release/keepassgtk-proxy" "${stage}/${bindir}/keepassgtk-proxy"

    install -Dm644 "${PROJECT_ROOT}/data/${APP_ID}.desktop" \
        "${stage}/usr/share/applications/${APP_ID}.desktop"
    install -Dm644 "${PROJECT_ROOT}/data/${APP_ID}.service" \
        "${stage}/usr/share/dbus-1/services/${APP_ID}.service"
    install -Dm644 "${PROJECT_ROOT}/data/${APP_ID}.metainfo.xml" \
        "${stage}/usr/share/metainfo/${APP_ID}.metainfo.xml"

    mkdir -p "${stage}/usr/share/icons"
    cp -a "${PROJECT_ROOT}/data/icons/hicolor" "${stage}/usr/share/icons/"

    install -Dm644 "${PROJECT_ROOT}/LICENSE" \
        "${stage}/usr/share/licenses/keepassgtk/LICENSE"

    install -Dm644 "${PROJECT_ROOT}/${GNOME_EXTENSION_DIR}/metadata.json" \
        "${stage}/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io/metadata.json"
    install -Dm644 "${PROJECT_ROOT}/${GNOME_EXTENSION_DIR}/extension.js" \
        "${stage}/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io/extension.js"

    compile_locales "$stage"
}

# installed_size prints the size of a staging tree in bytes, as expected by the
# Arch package metadata.
installed_size() {
    du -sb "$1" | cut -f1
}
