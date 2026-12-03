#!/usr/bin/env bash
# Compile po/<lang>.po into po/.build/<lang>/LC_MESSAGES/cargo-ftp.mo, where a
# run from the source tree (and install.sh) finds them.
set -euo pipefail
cd "$(dirname "$0")/.."
for po in po/*.po; do
  [ -e "$po" ] || continue
  lang=$(basename "$po" .po)
  mkdir -p "po/.build/$lang/LC_MESSAGES"
  msgfmt -o "po/.build/$lang/LC_MESSAGES/cargo-ftp.mo" "$po"
done
