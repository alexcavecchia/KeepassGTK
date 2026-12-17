#!/usr/bin/env bash
# Build a Flatpak bundle for KeepassGTK.
#
# The script packs the working tree into target/keepassgtk-src.tar.gz (skipping
# build artifacts), lets flatpak-builder build the manifest in a clean sandbox
# and exports a single-file bundle that can be installed with:
#
#   flatpak install --user target/keepassgtk.flatpak
#
# Requirements: flatpak, flatpak-builder and the org.gnome.Sdk//49 runtime
# (which already ships the Rust toolchain in /usr/lib/sdk/rust-stable). Cargo
# dependencies are vendored, so only the runtime may need to be downloaded.
#
# Output: target/keepassgtk.flatpak

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

BUILD_DIR="${ROOT}/target/flatpak-build"
REPO="${ROOT}/target/flatpak-repo"
STATE_DIR="${ROOT}/target/flatpak-state"
SRC_TAR="${ROOT}/target/keepassgtk-src.tar.gz"
MANIFEST="${ROOT}/packaging/flatpak/io.github.keepassgtk.KeepassGTK.yml"

for tool in flatpak flatpak-builder; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool not found; install flatpak and flatpak-builder" >&2
        exit 1
    fi
done

echo "Packing sources..."
# target/ contains build artifacts (tens of gigabytes) and the Flatpak output
# itself, so it must never be archived. .git is not needed to build.
tar --exclude='./target' \
    --exclude='./.git' \
    --exclude='./.flatpak-builder' \
    --exclude='./build' \
    -czf "$SRC_TAR" -C "$ROOT" .

rm -rf "$BUILD_DIR" "$REPO"
mkdir -p "$BUILD_DIR"

echo "Building with flatpak-builder..."
# flatpak-builder strips binaries with eu-strip from the host when
# --disable-rofiles-fuse is used, so elfutils must be installed as well.
flatpak-builder --force-clean --disable-rofiles-fuse \
    --state-dir="$STATE_DIR" \
    --repo="$REPO" \
    "$BUILD_DIR" "$MANIFEST"

echo "Building bundle..."
flatpak build-bundle "$REPO" "${ROOT}/target/keepassgtk.flatpak" io.github.keepassgtk.KeepassGTK
echo "Built ${ROOT}/target/keepassgtk.flatpak"
