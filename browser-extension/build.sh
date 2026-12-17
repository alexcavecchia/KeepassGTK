#!/usr/bin/env bash
# Build the KeepassGTK browser extension for Firefox and Chromium/Chrome.
#
# Produces, in ./dist:
#   keepassgtk-browser@keepassgtk.xpi   Firefox (unsigned, MV2)
#   keepassgtk-browser-chromium.zip     Chromium/Chrome (MV3, load unpacked)
#   keepassgtk-browser-chromium.crx     Chromium/Chrome (CRX3, signed)
#
# The Chrome key pair lives next to this script; keep it to preserve the
# extension ID across releases.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
EXT="$ROOT/extension"
DIST="$ROOT/dist"
STAGE="$DIST/stage"
KEY="$ROOT/chrome-key.pem"
DER="$ROOT/chrome-key.pub.der"

command -v zip >/dev/null || { echo "zip is required" >&2; exit 1; }

rm -rf "$DIST"
mkdir -p "$STAGE"

package() {
    local manifest="$1" output="$2"
    rm -rf "$STAGE/extension"
    cp -a "$EXT" "$STAGE/extension"
    install -m644 "$manifest" "$STAGE/extension/manifest.json"
    rm -rf "$STAGE/extension/.git" "$STAGE/extension/node_modules"
    (cd "$STAGE/extension" && zip -qr -X "$output" .)
    echo "wrote $output"
}

package "$ROOT/manifests/firefox.json" "$DIST/keepassgtk-browser@keepassgtk.xpi"
package "$ROOT/manifests/chromium.json" "$DIST/keepassgtk-browser-chromium.zip"

if [[ -f "$KEY" ]]; then
    if [[ ! -f "$DER" ]]; then
        openssl rsa -in "$KEY" -pubout -outform DER -out "$DER" 2>/dev/null
    fi
    python3 "$ROOT/build-crx.py" \
        --zip "$DIST/keepassgtk-browser-chromium.zip" \
        --key "$KEY" --der "$DER" \
        --output "$DIST/keepassgtk-browser-chromium.crx"
else
    echo "warning: $KEY not found, skipping CRX3 package" >&2
fi

rm -rf "$STAGE"
