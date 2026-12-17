#!/usr/bin/env bash
# Installs the KeepassGTK GNOME Shell extension for the current user.
#
# Distributions that package KeepassGTK can install the same files under
# /usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io instead.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UUID="keepassgtk@keepassgtk.github.io"
SOURCE="$ROOT/gnome-extension/$UUID"
TARGET="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"

if [ ! -f "$SOURCE/metadata.json" ] || [ ! -f "$SOURCE/extension.js" ]; then
    echo "Extension sources not found in $SOURCE" >&2
    exit 1
fi

mkdir -p "$TARGET"
install -m644 "$SOURCE/metadata.json" "$TARGET/metadata.json"
install -m644 "$SOURCE/extension.js" "$TARGET/extension.js"

echo "Installed $UUID to $TARGET"
echo
echo "Enable it after the next GNOME Shell login with:"
echo "  gnome-extensions enable $UUID"
echo
echo "On Wayland, log out and back in before enabling the extension."
