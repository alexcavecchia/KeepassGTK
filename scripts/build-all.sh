#!/usr/bin/env bash
# Build every distribution package supported by the repository.
#
# Each format can also be built individually; see docs/PACKAGING.md. The script
# stops at the first failure so a broken package is never mistaken for a
# successful build.
#
# Usage: ./scripts/build-all.sh [deb rpm arch flatpak appimage ...]

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [ "$#" -gt 0 ]; then
    FORMATS=("$@")
else
    FORMATS=(deb rpm arch flatpak appimage)
fi

for format in "${FORMATS[@]}"; do
    case "$format" in
        deb) script="build-deb.sh" ;;
        rpm) script="build-rpm.sh" ;;
        arch) script="build-arch.sh" ;;
        flatpak) script="build-flatpak.sh" ;;
        appimage) script="build-appimage.sh" ;;
        *)
            echo "unknown format: $format (use deb, rpm, arch, flatpak or appimage)" >&2
            exit 2
            ;;
    esac
    echo
    echo "==> $script"
    "./scripts/$script"
done

echo
echo "Artifacts in target/:"
ls -lh target/*.deb target/*.rpm target/*.pkg.tar.zst \
    target/*.flatpak target/*.AppImage 2>/dev/null || true
