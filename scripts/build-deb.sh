#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ARCH="$(dpkg --print-architecture)"
VERSION="$(grep '^version' Cargo.toml | head -1 | sed -E 's/.*"([^"]+)".*/\1/')"
PKG="keepassgtk_${VERSION}_${ARCH}"
STAGE="/tmp/opencode/${PKG}"

echo "Building release binary..."
cargo build --release

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" "$STAGE/usr/bin" "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/256x256/apps" "$STAGE/usr/share/metainfo" \
  "$STAGE/usr/share/dbus-1/services" \
  "$STAGE/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io" \
  "$STAGE/usr/share/icons/hicolor/scalable/apps" \
  "$STAGE/usr/share/icons/hicolor/scalable/actions" \
  "$STAGE/usr/share/icons/hicolor/symbolic/apps" \
  "$STAGE/usr/share/icons/hicolor/symbolic/actions"

install -m755 "target/release/keepassgtk" "$STAGE/usr/bin/keepassgtk"
install -m755 "target/release/keepassgtk-proxy" "$STAGE/usr/bin/keepassgtk-proxy"
install -m644 "data/io.github.keepassgtk.KeepassGTK.desktop" "$STAGE/usr/share/applications/"
install -m644 "data/io.github.keepassgtk.KeepassGTK.service" "$STAGE/usr/share/dbus-1/services/"
install -m644 "data/icons/hicolor/256x256/apps/io.github.keepassgtk.KeepassGTK.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/"
install -m644 "data/icons/hicolor/scalable/apps/io.github.keepassgtk.KeepassGTK.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/"
install -m644 "data/icons/hicolor/symbolic/apps/io.github.keepassgtk.KeepassGTK-symbolic.svg" "$STAGE/usr/share/icons/hicolor/symbolic/apps/"
install -m644 data/icons/hicolor/symbolic/actions/*.svg "$STAGE/usr/share/icons/hicolor/symbolic/actions/"
install -m644 data/icons/hicolor/scalable/actions/*.svg "$STAGE/usr/share/icons/hicolor/scalable/actions/"
install -m644 "data/io.github.keepassgtk.KeepassGTK.metainfo.xml" "$STAGE/usr/share/metainfo/"
install -m644 "gnome-extension/keepassgtk@keepassgtk.github.io/metadata.json" \
  "$STAGE/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io/"
install -m644 "gnome-extension/keepassgtk@keepassgtk.github.io/extension.js" \
  "$STAGE/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io/"

# Derive shared-library dependencies from the release binary so the package
# does not install on systems without GTK4 / libadwaita.
SHLIB_TMP="$(mktemp -d)"
mkdir -p "$SHLIB_TMP/debian"
cat > "$SHLIB_TMP/debian/control" <<'CTRL'
Source: keepassgtk
Section: utils
Priority: optional
Maintainer: KeepassGTK Developers <dev@keepassgtk>
Standards-Version: 4.6.2

Package: keepassgtk
Architecture: any
Description: KeepassGTK password manager
 A Rust port of KeePassXC with a LibAdwaita interface.
CTRL
DEPENDS="$(cd "$SHLIB_TMP" && dpkg-shlibdeps -O "${ROOT}/target/release/keepassgtk" 2>/dev/null \
  | sed -n 's/^shlibs:Depends=//p' || true)"
rm -rf "$SHLIB_TMP"
# Ubuntu 24.04 renamed glib's runtime package to the t64 variant; accept both
# so the same .deb also installs on releases that still ship libglib2.0-0.
DEPENDS="${DEPENDS//libglib2.0-0t64/libglib2.0-0 | libglib2.0-0t64}"
# libsodium is opened with dlopen, so dpkg-shlibdeps cannot see it. It is only
# needed for browser integration, but keeping it as a hard dependency makes the
# extension work out of the box.
case " ${DEPENDS} " in
  *" libsodium23 "*) ;;
  *) DEPENDS="${DEPENDS:+$DEPENDS, }libsodium23" ;;
esac
# curl fetches favicons and the Simple Icons cache on systems without a local
# checkout of the icon repository.
case " ${DEPENDS} " in
  *" curl "*) ;;
  *) DEPENDS="${DEPENDS:+$DEPENDS, }curl" ;;
esac
DEPENDS_EXTRA=""
if [ -n "$DEPENDS" ]; then
  DEPENDS_EXTRA="Depends: ${DEPENDS}"
fi

# Compile the gettext catalogs. Empty catalogs stay in the source tree as
# translation templates; only languages with actual translations are installed.
if command -v msgfmt >/dev/null 2>&1; then
  for po in po/*.po; do
    [ -f "$po" ] || continue
    lang="$(basename "$po" .po)"
    if ! grep -q '^msgstr "[^"]' "$po"; then
      continue
    fi
    locdir="$STAGE/usr/share/locale/$lang/LC_MESSAGES"
    mkdir -p "$locdir"
    msgfmt --check -o "$locdir/keepassgtk.mo" "$po"
  done
else
  echo "msgfmt not found; skipping translations" >&2
fi

cat > "$STAGE/DEBIAN/control" <<CTRL
Package: keepassgtk
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Maintainer: KeepassGTK Developers <dev@keepassgtk>
Description: KeepassGTK password manager
 A Rust port of KeePassXC with a LibAdwaita interface.
${DEPENDS_EXTRA}
CTRL

dpkg-deb --root-owner-group --build "$STAGE" "${ROOT}/target/${PKG}.deb"
echo "Built ${ROOT}/target/${PKG}.deb"
