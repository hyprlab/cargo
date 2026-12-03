#!/usr/bin/env bash
# Remove what install.sh put under a prefix (default ~/.local).
set -euo pipefail
prefix="${1:-$HOME/.local}"
rm -f "$prefix/bin/cargo-ftp" \
  "$prefix/share/applications/co.hyprlab.Cargo.desktop" \
  "$prefix/share/metainfo/co.hyprlab.Cargo.metainfo.xml" \
  "$prefix/share/icons/hicolor/scalable/apps/co.hyprlab.Cargo.svg" \
  "$prefix/share/icons/hicolor/symbolic/apps/co.hyprlab.Cargo-symbolic.svg"
find "$prefix/share/locale" -name cargo-ftp.mo -delete 2>/dev/null || true
echo "Removed from $prefix"
