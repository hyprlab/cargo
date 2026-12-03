#!/usr/bin/env bash
#
# Build the AppImage.
#
#   tools/build-appimage.sh          # builds it in a container, from the host
#   tools/build-appimage.sh --beta   # the beta app, whatever the version
#   CARGO_FTP_SRC=<checkout> tools/build-appimage.sh
#                                    # builds another checkout (a tag) with
#                                    # this script
#
# Output lands in packaging/out/:
#   Cargo-<arch>.AppImage            the stable bundle
#   Cargo-Beta-<arch>.AppImage       the beta, when the version is X.Y.Z-beta.N
#
# A beta is the beta app, as in the Flatpak: built with the `beta` feature,
# app ID co.hyprlab.Cargo.Beta, its own launcher and icon. Outside the
# Flatpak both read ~/.config/cargo-ftp, so a tester keeps their sites.
#
# Both update from cargo.hyprlab.co, which serves the newest AppImage of each
# channel and its .zsync file. The address is written in here so that a
# bundle taken from the GitHub release updates from the same place as one
# downloaded from the site; Flatout, finding the address it would write
# already there, publishes the bundle unchanged and makes the .zsync itself.
# Nothing here signs the bundle: a signature would cover that address and
# stop Flatout from correcting it.
#
# Unlike the RPM, this carries every library the app needs, down to glibc and
# the dynamic linker, so one file runs on any distribution. The machinery is
# pkgforge's: `quick-sharun` collects the libraries (including the dlopened
# ones, the image loaders among them, which ldd never sees), rewrites the
# binary to load them from inside the bundle, and packs the result with
# appimagetool. See https://github.com/pkgforge-dev/Anylinux-AppImages.
#
# The build happens inside Arch, because the libraries have to be current
# (libadwaita 1.7 and later) and because Arch keeps 32-bit libraries out of
# /usr/lib, which the collector relies on. Run from the host, this script
# re-runs itself in a container; in CI it is already inside one and builds in
# place.
set -euo pipefail

# HERE is the checkout this script is in; ROOT is the source being built.
# They differ when an older tag is built with today's script (CI does that
# for a hand-started run).
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ROOT="$(cd "${CARGO_FTP_SRC:-$HERE}" && pwd)"
ARCH="$(uname -m)"
IMAGE="${CARGO_FTP_APPIMAGE_IMAGE:-ghcr.io/pkgforge-dev/archlinux:latest}"
SITE="https://cargo.hyprlab.co"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"

BETA=0
case "${1:-}" in
    --beta) BETA=1 ;;
    "")     ;;
    *)      echo "usage: $0 [--beta]" >&2; exit 1 ;;
esac
case "$VERSION" in *-*) BETA=1 ;; esac
if [ "$BETA" = 1 ]; then
    APP_ID="co.hyprlab.Cargo.Beta"
    BIN="cargo-ftp-beta"
    NAME="Cargo-Beta"
    FEATURES=(--features beta)
    BETA_ARG=(--beta)
    UPDATES="$SITE/download/beta/$NAME-$ARCH.AppImage.zsync"
else
    APP_ID="co.hyprlab.Cargo"
    BIN="cargo-ftp"
    NAME="Cargo"
    FEATURES=()
    BETA_ARG=()
    UPDATES="$SITE/download/$NAME-$ARCH.AppImage.zsync"
fi

# ---------------------------------------------------------------- host side

if [ ! -f /etc/arch-release ]; then
    OUT="$HERE/packaging/out"
    mkdir -p "$OUT"
    echo "==> Building in $IMAGE (podman)"
    # The tree is copied in rather than built in place: the build installs
    # itself into the container's /usr, and target/ must not be shared with
    # the host's own builds (other libraries, other linker). Named volumes
    # keep the container's target/ and crate downloads between runs so a
    # second build is incremental.
    #
    # `label=disable`: SELinux would otherwise deny the container access to
    # the repository rather than relabel it, and relabelling a working tree
    # to please one build is not a trade worth making.
    exec podman run --rm \
        --security-opt label=disable \
        -v "$ROOT":/src:ro \
        -v "$HERE":/here:ro \
        -v "$OUT":/out \
        -v cargo-ftp-appimage-target:/build/target \
        -v cargo-ftp-appimage-cargo:/root/.cargo \
        "$IMAGE" \
        sh -euc '
            mkdir -p /build
            tar -C /src --exclude=./target --exclude=./temp --exclude=./.git \
                        --exclude=./dist --exclude=./packaging/out \
                        --exclude=./.flatpak-builder --exclude=./build-dir \
                        --exclude=./AppDir --exclude="./target-*" --exclude=./.claude -cf - . \
                | tar -C /build -xf -
            CARGO_FTP_SRC=/build exec /here/tools/build-appimage.sh "$@"
        ' sh "${BETA_ARG[@]}"
fi

# ------------------------------------------------------------ container side

# /out is the host's packaging/out when this script re-ran itself above; in CI
# nothing is mounted there and the artifacts stay in the checkout.
OUT="$([ -d /out ] && echo /out || echo "$ROOT/packaging/out")"
mkdir -p "$OUT"

echo "==> Installing build and runtime dependencies"
# Xvfb gives quick-sharun a display to start the app on under strace, which is
# how it finds the libraries loaded with dlopen; without one it skips that
# step and bundles only what the binary links.
pacman -Syu --noconfirm --needed \
    base-devel git rust pkgconf patchelf wget strace file xorg-server-xvfb \
    gtk4 libadwaita librsvg gettext desktop-file-utils \
    adwaita-icon-theme hicolor-icon-theme

echo "==> Fetching quick-sharun"
sharun_base="https://raw.githubusercontent.com/pkgforge-dev/Anylinux-AppImages/refs/heads/main/useful-tools"
wget -q "$sharun_base/quick-sharun.sh"       -O /usr/bin/quick-sharun
wget -q "$sharun_base/get-debloated-pkgs.sh" -O /usr/bin/get-debloated-pkgs
chmod +x /usr/bin/quick-sharun /usr/bin/get-debloated-pkgs
# Slimmer builds of Mesa, libicu and friends, which are most of what a GTK
# bundle weighs beyond GTK itself.
get-debloated-pkgs --add-common --prefer-nano

echo "==> Building the release binary ($APP_ID $VERSION)"
cd "$ROOT"
cargo build --release --locked "${FEATURES[@]}"

echo "==> Installing into /usr"
# The layout the RPM installs (packaging/fedora/cargo-ftp.spec): the
# collector reads the app out of /usr, and the app finds its catalogues
# relative to the binary, so what works there works inside the bundle.
install -Dm755 target/release/cargo-ftp "/usr/bin/$BIN"
CARGO_FTP_SRC="$ROOT" sh "$HERE/tools/install-data.sh" "${BETA_ARG[@]}" /usr
desktop-file-validate "/usr/share/applications/$APP_ID.desktop"

echo "==> Collecting the dependencies"
export APPDIR="$ROOT/AppDir"
export VERSION ARCH
export ICON="/usr/share/icons/hicolor/256x256/apps/$APP_ID.png"
export DESKTOP="/usr/share/applications/$APP_ID.desktop"
export OUTPATH="$OUT"
export OUTNAME="$NAME-$ARCH.AppImage"
# The window has to match the launcher's StartupWMClass or the desktop shows
# the app twice in the dock; on X11 the class comes out wrong without the shim.
export STARTUPWMCLASS="$APP_ID"
export GTK_CLASS_FIX=1
# What AppImage updaters (AppImageUpdate, AppManager, Gear Lever) read to
# update in place: the address of the newest .zsync on this channel, the one
# Flatout writes (see the top of this file).
export UPINFO="zsync|$UPDATES"

quick-sharun "/usr/bin/$BIN"

# Pin the message catalogues rather than leave them to be found: src/i18n.rs
# looks beside the binary, which happens to land in the right place in the
# bundle's layout, and a layout change upstream should not silently turn the
# app monolingual.
echo 'CARGO_FTP_LOCALEDIR=${SHARUN_DIR}/share/locale' >> "$APPDIR/.env"

echo "==> Packing"
quick-sharun --make-appimage

# The .zsync quick-sharun writes is for its own address; Flatout makes the
# one that is served.
rm -f "$OUT/$NAME-$ARCH.AppImage.zsync"

echo "==> AppImage in $OUT:"
ls -lh "$OUT/$NAME-$ARCH.AppImage"
