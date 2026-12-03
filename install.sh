#!/usr/bin/env bash
# Install a release build of Cargo under a prefix (default ~/.local).
#   cargo build --release && ./install.sh [PREFIX]
set -euo pipefail
cd "$(dirname "$0")"
prefix="${1:-$HOME/.local}"
bin=target/release/cargo-ftp
[ -x "$bin" ] || { echo "Build first: cargo build --release" >&2; exit 1; }
install -Dm755 "$bin" "$prefix/bin/cargo-ftp"
install -Dm644 data/co.hyprlab.Cargo.desktop "$prefix/share/applications/co.hyprlab.Cargo.desktop"
install -Dm644 data/co.hyprlab.Cargo.metainfo.xml "$prefix/share/metainfo/co.hyprlab.Cargo.metainfo.xml"
# Every size the icon comes in: the scalable one, the symbolic one, and the
# PNGs drawn for small sizes.
(cd data/icons && find hicolor -type f) | while read -r icon; do
  install -Dm644 "data/icons/$icon" "$prefix/share/icons/$icon"
done
if [ -d po/.build ]; then
  for mo in po/.build/*/LC_MESSAGES/cargo-ftp.mo; do
    [ -e "$mo" ] || continue
    lang=$(basename "$(dirname "$(dirname "$mo")")")
    install -Dm644 "$mo" "$prefix/share/locale/$lang/LC_MESSAGES/cargo-ftp.mo"
  done
fi
gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" 2>/dev/null || true
update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
echo "Installed under $prefix"
