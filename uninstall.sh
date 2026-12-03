#!/usr/bin/env bash
# Remove what install.sh put under a prefix (default ~/.local).
set -euo pipefail
prefix="${1:-$HOME/.local}"
rm -f "$prefix/bin/cargo-ftp" \
  "$prefix/share/applications/co.hyprlab.Cargo.desktop" \
  "$prefix/share/metainfo/co.hyprlab.Cargo.metainfo.xml"
find "$prefix/share/icons/hicolor" -name 'co.hyprlab.Cargo*' -delete 2>/dev/null || true
find "$prefix/share/locale" -name cargo-ftp.mo -delete 2>/dev/null || true
echo "Removed from $prefix"
