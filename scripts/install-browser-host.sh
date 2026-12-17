#!/usr/bin/env bash
# Install the native messaging host manifests for the current user.
#
# The .deb installs the same manifests system-wide; this script is for
# development builds and for users who run KeepassGTK from a Flatpak or a
# local build.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST_PATH="${KEEPASSGTK_PROXY:-/usr/bin/keepassgtk-proxy}"

FIREFOX_DIR="$HOME/.mozilla/native-messaging-hosts"
CHROME_DIRS=(
    "$HOME/.config/google-chrome/NativeMessagingHosts"
    "$HOME/.config/chromium/NativeMessagingHosts"
    "$HOME/.config/microsoft-edge/NativeMessagingHosts"
)

mkdir -p "$FIREFOX_DIR"
sed "s#/usr/bin/keepassgtk-proxy#${HOST_PATH}#" \
    "$ROOT/data/native-messaging/io.github.keepassgtk.browser.json" \
    > "$FIREFOX_DIR/io.github.keepassgtk.browser.json"

for dir in "${CHROME_DIRS[@]}"; do
    mkdir -p "$dir"
    sed "s#/usr/bin/keepassgtk-proxy#${HOST_PATH}#" \
        "$ROOT/data/native-messaging/io.github.keepassgtk.browser.chrome.json" \
        > "$dir/io.github.keepassgtk.browser.json"
done

echo "Installed native messaging host manifests."
echo "Firefox extension: load $ROOT/browser-extension/dist/keepassgtk-browser@keepassgtk.xpi"
echo "Chromium extension: load unpacked $ROOT/browser-extension/extension (after copying manifests/chromium.json to manifest.json)"
