#!/bin/sh
#
# Install the launcher, metainfo, icons and message catalogues under a prefix.
#
#   tools/install-data.sh PREFIX             # the stable app, co.hyprlab.Cargo
#   tools/install-data.sh --beta PREFIX      # the beta, co.hyprlab.Cargo.Beta
#
# Every package runs this, so they all carry the same files: the Flatpak
# manifests (PREFIX /app), tools/build-packages.sh for the RPM and the Debian
# package, and tools/build-appimage.sh. The binary is the caller's to install.
#
# The beta's files are made here from the stable ones in data/ rather than
# kept beside them, so there is one launcher and one metainfo to maintain.
# The beta has its own app ID, name, icon name and command (cargo-ftp-beta in
# every package, the Flatpak included), so that it installs beside the stable
# app and the desktop never mistakes one for the other. Its catalogues are
# named for its own text domain, cargo-ftp-beta, so that the two native
# packages never own the same file.
#
# Plain sh, sed and msgfmt: the Flatpak SDK, Debian, Fedora and Arch all have
# them, and nothing else.
set -eu

BETA=0
if [ "${1:-}" = "--beta" ]; then
    BETA=1
    shift
fi
PREFIX="${1:?usage: tools/install-data.sh [--beta] PREFIX}"
# CARGO_FTP_SRC: the tree whose data/ and po/ to install, when that is not
# the one this script is in (tools/build-packages.sh building a tag).
ROOT="${CARGO_FTP_SRC:-$(cd "$(dirname "$0")/.." && pwd)}"
STABLE_ID="co.hyprlab.Cargo"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ "$BETA" = 1 ]; then
    APP_ID="$STABLE_ID.Beta"
    DOMAIN="cargo-ftp-beta"
    sed -e "s/$STABLE_ID/$APP_ID/g" \
        -e 's/^Name=Cargo$/Name=Cargo (beta)/' \
        -e 's/^Exec=cargo-ftp\b/Exec=cargo-ftp-beta/' \
        "$ROOT/data/$STABLE_ID.desktop" > "$WORK/$APP_ID.desktop"
    # A first paragraph, so software centres say which one this is.
    sed -e "s/$STABLE_ID/$APP_ID/g" \
        -e 's|<name>Cargo</name>|<name>Cargo (beta)</name>|' \
        -e '/<description>/a\
    <p>\
      The beta of Cargo, with changes before they reach the stable release.\
      It shares its sites and settings with the stable release.\
    </p>' \
        "$ROOT/data/$STABLE_ID.metainfo.xml" > "$WORK/$APP_ID.metainfo.xml"
    grep -q "^Name=Cargo (beta)$" "$WORK/$APP_ID.desktop" \
        && grep -q "^Exec=cargo-ftp-beta" "$WORK/$APP_ID.desktop" \
        && grep -q "<name>Cargo (beta)</name>" "$WORK/$APP_ID.metainfo.xml" \
        || { echo "install-data.sh: data/ no longer has the lines the beta is made from" >&2; exit 1; }
else
    APP_ID="$STABLE_ID"
    DOMAIN="cargo-ftp"
    cp "$ROOT/data/$APP_ID.desktop" "$ROOT/data/$APP_ID.metainfo.xml" "$WORK/"
fi

# Translated fields merged in from po/ (po/LINGUAS names the languages).
mkdir -p "$PREFIX/share/applications" "$PREFIX/share/metainfo"
msgfmt --desktop --template="$WORK/$APP_ID.desktop" -d "$ROOT/po" \
    -o "$PREFIX/share/applications/$APP_ID.desktop"
msgfmt --xml --template="$WORK/$APP_ID.metainfo.xml" -d "$ROOT/po" \
    -o "$PREFIX/share/metainfo/$APP_ID.metainfo.xml"

for po in "$ROOT"/po/*.po; do
    [ -e "$po" ] || continue
    lang="$(basename "$po" .po)"
    mkdir -p "$PREFIX/share/locale/$lang/LC_MESSAGES"
    msgfmt -o "$PREFIX/share/locale/$lang/LC_MESSAGES/$DOMAIN.mo" "$po"
done

# Every size the icon comes in. The beta has an icon of its own, drawn for
# it, under its own app ID; the names are matched whole, so the stable app
# does not take the beta's icons along.
( cd "$ROOT/data/icons" && find hicolor -type f \( -name "$APP_ID.png" -o -name "$APP_ID.svg" -o -name "$APP_ID-symbolic.svg" \) ) | while read -r icon; do
    mkdir -p "$PREFIX/share/icons/$(dirname "$icon")"
    cp "$ROOT/data/icons/$icon" "$PREFIX/share/icons/$icon"
    chmod 644 "$PREFIX/share/icons/$icon"
done
test -f "$PREFIX/share/icons/hicolor/scalable/apps/$APP_ID.svg" \
    || { echo "install-data.sh: no icon for $APP_ID in data/icons" >&2; exit 1; }

# The Flatpak's restart helper (src/restart.rs): Restart Now, after an
# update, asks the bus for this name, and Flatpak turns Exec into a
# `flatpak run` of the newest installed build. Outside Flatpak the app
# starts the helper itself and needs no service.
if [ "$PREFIX" = /app ]; then
    if [ "$BETA" = 1 ]; then BIN=cargo-ftp-beta; else BIN=cargo-ftp; fi
    mkdir -p "$PREFIX/share/dbus-1/services"
    printf '[D-BUS Service]\nName=%s.Restart\nExec=/app/bin/%s --restart-helper\n' "$APP_ID" "$BIN" \
        > "$PREFIX/share/dbus-1/services/$APP_ID.Restart.service"
fi
