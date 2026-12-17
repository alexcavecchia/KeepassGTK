#!/usr/bin/env bash
# Build a portable AppImage for KeepassGTK.
#
# The script stages the shared payload in an AppDir, bundles the GTK4 and
# libadwaita runtime plus their transitive dependencies with linuxdeploy and
# the GTK plugin, and finally packs everything with appimagetool. The three
# helper tools are downloaded into target/appimage-tools on first use.
#
# Requirements: cargo, curl, msgfmt (gettext), pkg-config and the GTK4
# development headers (needed by the linuxdeploy GTK plugin).
#
# Output: target/KeepassGTK-<version>-<arch>.AppImage

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/package-common.sh
source scripts/package-common.sh

VERSION="$(project_version)"
ARCH="$(uname -m)"
TOOLS_DIR="${ROOT}/target/appimage-tools"
APPDIR="${ROOT}/target/AppDir"

LINUXDEPLOY="${TOOLS_DIR}/linuxdeploy-${ARCH}.AppImage"
APPIMAGETOOL="${TOOLS_DIR}/appimagetool-${ARCH}.AppImage"
GTK_PLUGIN="${TOOLS_DIR}/linuxdeploy-plugin-gtk.sh"

download() {
    local url="$1" dest="$2"
    if [ -x "$dest" ]; then
        return 0
    fi
    echo "Downloading $(basename "$dest")..."
    curl -fsSL --retry 3 -o "$dest" "$url"
    chmod +x "$dest"
}

mkdir -p "$TOOLS_DIR"
download "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-${ARCH}.AppImage" "$LINUXDEPLOY"
download "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage" "$APPIMAGETOOL"
download "https://github.com/linuxdeploy/linuxdeploy-plugin-gtk/raw/master/linuxdeploy-plugin-gtk.sh" "$GTK_PLUGIN"

echo "Building release binary..."
build_release

echo "Staging AppDir..."
rm -rf "$APPDIR"
stage_installation "$APPDIR"

# appimagetool expects the desktop entry and the application icon at the root
# of the AppDir.
install -m644 "${ROOT}/data/${APP_ID}.desktop" "${APPDIR}/${APP_ID}.desktop"
install -m644 "${ROOT}/data/icons/hicolor/scalable/apps/${APP_ID}.svg" "${APPDIR}/${APP_ID}.svg"

# Custom AppRun: the GTK plugin replaces it with one that exports the bundled
# GSettings schemas and gdk-pixbuf loaders; PATH is prepended by the plugin as
# well. This file is only used if the plugin skips AppRun generation.
cat > "${APPDIR}/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
export LD_LIBRARY_PATH="$HERE/usr/lib:$HERE/usr/lib/x86_64-linux-gnu:$LD_LIBRARY_PATH"
export XDG_DATA_DIRS="$HERE/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
exec "$HERE/usr/bin/keepassgtk" "$@"
APPRUN
chmod +x "${APPDIR}/AppRun"

# AppImages cannot rely on FUSE inside containers or CI; extract-and-run lets
# both helpers execute without mounting themselves.
export APPIMAGE_EXTRACT_AND_RUN=1
export DEPLOY_GTK_VERSION=4
export NO_STRIP="${NO_STRIP:-}"

echo "Bundling GTK4 runtime with linuxdeploy..."
"$LINUXDEPLOY" --appdir "$APPDIR" \
    --executable "${APPDIR}/usr/bin/keepassgtk" \
    --executable "${APPDIR}/usr/bin/keepassgtk-proxy" \
    --executable "$(command -v curl)" \
    --desktop-file "${APPDIR}/${APP_ID}.desktop" \
    --icon-file "${APPDIR}/${APP_ID}.svg" \
    --plugin gtk

# libsodium is opened at runtime with dlopen, so linuxdeploy cannot discover it
# from the ELF headers. Bundle it when the build host has it; without it only
# the browser integration is disabled inside the AppImage.
for dir in "/usr/lib/${ARCH}-linux-gnu" "/lib/${ARCH}-linux-gnu" /usr/lib64 /usr/lib; do
    if compgen -G "${dir}/libsodium.so.*" > /dev/null; then
        mkdir -p "${APPDIR}/usr/lib"
        cp -a "${dir}"/libsodium.so.* "${APPDIR}/usr/lib/"
        echo "Bundled libsodium from ${dir}"
        break
    fi
done

OUT="${ROOT}/target/KeepassGTK-${VERSION}-${ARCH}.AppImage"
echo "Packing AppImage..."
ARCH="$ARCH" "$APPIMAGETOOL" --no-appstream "$APPDIR" "$OUT"

chmod +x "$OUT"
echo "Built ${OUT}"
