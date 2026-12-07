#!/usr/bin/env bash
#
# Build the native (non-Flatpak) packages for Fedora and Debian/Ubuntu.
#
#   tools/build-packages.sh                # both
#   tools/build-packages.sh rpm            # the RPM
#   tools/build-packages.sh deb            # the Debian package
#   tools/build-packages.sh all --beta     # the beta packages from any version
#   CARGO_FTP_SRC=<checkout> tools/build-packages.sh
#                                          # another checkout (a tag) with this script
#
# Output lands in packaging/out/:
#   cargo-ftp-<ver>-1.fc44.<arch>.rpm        built on Fedora 44
#   cargo-ftp_<ver>-1_<arch>.deb             built on Debian 13
#   cargo-ftp-beta-…                         the same for the beta
#
# A version with a prerelease (1.0.0-beta.1) is the beta app: built with the
# `beta` feature, package cargo-ftp-beta, binary /usr/bin/cargo-ftp-beta, app
# ID co.hyprlab.Cargo.Beta. It installs beside the stable package and shares
# its settings, so a tester never has to choose. Package versions can't hold
# the dash: 1.0.0-beta.1 becomes 1.0.0~beta.1, which sorts before 1.0.0.
#
# Each package wraps a release binary built against its own distribution's
# libraries, in a container of the oldest release it supports, because a
# binary links against the C library it was built on and refuses an older
# one. Fedora 44 for the RPM (it installs on 45 too); Debian 13 for the deb,
# the oldest Debian with the libadwaita 1.7 the app needs, which also covers
# the Ubuntu releases that have it. On those systems, or in CI's containers,
# the build runs in place.
#
# Nothing here signs a package: Flatout signs the RPMs and the Debian
# packages when they are published, with the key the repository files below
# name.
set -euo pipefail

# HERE is the checkout this script is in; ROOT is the source being built.
# They differ when a tag is built with today's script.
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ROOT="$(cd "${CARGO_FTP_SRC:-$HERE}" && pwd)"
OUT="$HERE/packaging/out"
RPM_IMAGE="${CARGO_FTP_RPM_IMAGE:-registry.fedoraproject.org/fedora:44}"
DEB_IMAGE="${CARGO_FTP_DEB_IMAGE:-docker.io/library/rust:1-trixie}"

WHAT=all
BETA=0
for arg in "$@"; do
    case "$arg" in
        rpm|deb|all) WHAT="$arg" ;;
        --beta)      BETA=1 ;;
        *)           echo "usage: $0 [rpm|deb|all] [--beta]" >&2; exit 1 ;;
    esac
done

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
PKG_VERSION="${VERSION//-/\~}"
case "$VERSION" in *-*) BETA=1 ;; esac
if [ "$BETA" = 1 ]; then
    PKG="cargo-ftp-beta"
    APP_ID="co.hyprlab.Cargo.Beta"
    FEATURES=(--features beta)
    BETA_ARG=(--beta)
    REPO="cargo-beta"
else
    PKG="cargo-ftp"
    APP_ID="co.hyprlab.Cargo"
    FEATURES=()
    BETA_ARG=()
    REPO="cargo"
fi

[ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"
# /out is the host's packaging/out when this script re-ran itself in a
# container below.
[ -n "${CARGO_FTP_IN_CONTAINER:-}" ] && [ -d /out ] && OUT=/out
mkdir -p "$OUT"

# Re-run this script in $1 for package format $2. The tree is copied in so
# target/ is never shared with the host's own builds (other libraries, other
# linker); named volumes keep the container's target/ and toolchain between
# runs so a second build is incremental. `label=disable` spares relabelling
# the working tree for SELinux.
in_container() {
    local image="$1" what="$2"; shift 2
    echo "==> Building the $what package in $image (podman)"
    podman run --rm \
        --security-opt label=disable \
        -e CARGO_FTP_IN_CONTAINER=1 \
        -e CARGO_FTP_ALLOW_KEYLESS="${CARGO_FTP_ALLOW_KEYLESS:-}" \
        -v "$ROOT":/src:ro \
        -v "$HERE":/here:ro \
        -v "$OUT":/out \
        "$@" \
        "$image" \
        sh -euc '
            mkdir -p /build
            tar -C /src --exclude=./target --exclude=./temp --exclude=./.git \
                        --exclude=./dist --exclude=./packaging/out \
                        --exclude=./.flatpak-builder --exclude=./build-dir \
                        --exclude=./AppDir --exclude="./target-*" --exclude=./.claude -cf - . \
                | tar -C /build -xf -
            CARGO_FTP_SRC=/build exec /here/tools/build-packages.sh "$@"
        ' sh "$what" "${BETA_ARG[@]}"
}

# The payload both packages carry, staged into $1: the release binary under
# its channel's name, the license, and share/ from tools/install-data.sh
# (launcher, metainfo, icons, message catalogues).
stage_payload() {
    local stage="$1"
    mkdir -p "$stage"
    install -m755 "$ROOT/target/release/cargo-ftp" "$stage/$PKG"
    cp "$ROOT/LICENSE" "$stage/LICENSE"
    CARGO_FTP_SRC="$ROOT" sh "$HERE/tools/install-data.sh" "${BETA_ARG[@]}" "$stage"
}

build_binary() {
    echo "==> Building the release binary ($APP_ID $VERSION, $(. /etc/os-release && echo "$PRETTY_NAME"))"
    ( cd "$ROOT" && cargo build --release --locked "${FEATURES[@]}" )
}

build_rpm() {
    if [ -z "${CARGO_FTP_IN_CONTAINER:-}" ] && [ -z "${CARGO_FTP_RPM_HOST:-}" ] \
        && [ "$(. /etc/os-release && echo "$ID-$VERSION_ID")" != "fedora-44" ]; then
        in_container "$RPM_IMAGE" rpm \
            -v cargo-ftp-rpm-target:/build/target \
            -v cargo-ftp-rpm-cargo:/root/.cargo \
            -v cargo-ftp-rpm-rustup:/root/.rustup
        return
    fi

    if [ -n "${CARGO_FTP_IN_CONTAINER:-}" ]; then
        echo "==> Installing build dependencies"
        dnf install -y -q --setopt=install_weak_deps=False \
            gcc gtk4-devel libadwaita-devel gettext rpm-build tar >/dev/null
        # rustup's stable, as on the host, rather than Fedora's packaged Rust,
        # which can trail the language features in use.
        if ! command -v cargo >/dev/null; then
            [ -x "$HOME/.cargo/bin/rustup" ] \
                || curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --no-modify-path
            export PATH="$HOME/.cargo/bin:$PATH"
            rustup -q default stable >/dev/null
        fi
    fi

    build_binary

    echo "==> Staging the RPM payload"
    local work stage arch
    work="$(mktemp -d)"
    stage="$work/$PKG-$PKG_VERSION-bin"
    stage_payload "$stage"
    # The dnf repository on cargo.hyprlab.co, the file the site serves at
    # /rpm/<repo>.repo, so a package installed from a download keeps updating
    # with the rest of the system. Each channel's package carries its own.
    cp "$HERE/packaging/fedora/$REPO.repo" "$stage/$REPO.repo"
    mkdir -p "$work/rpmbuild/SOURCES"
    tar -C "$work" -cf "$work/rpmbuild/SOURCES/$PKG-$PKG_VERSION-bin.tar" "$PKG-$PKG_VERSION-bin"

    echo "==> rpmbuild"
    local bcond=(--without beta)
    [ "$BETA" = 1 ] && bcond=(--with beta)
    rpmbuild -bb --quiet "${bcond[@]}" \
        --define "_topdir $work/rpmbuild" \
        --define "pkgversion $PKG_VERSION" \
        "$HERE/packaging/fedora/cargo-ftp.spec"
    # x86_64 here; aarch64 when the arm64 CI job runs this.
    arch="$(rpm --eval '%{_arch}')"
    cp "$work/rpmbuild/RPMS/$arch/$PKG-$PKG_VERSION-"*.rpm "$OUT/"
    rm -rf "$work"
    echo "==> RPM done"
}

build_deb() {
    if [ -z "${CARGO_FTP_IN_CONTAINER:-}" ] && [ ! -f /etc/debian_version ]; then
        in_container "$DEB_IMAGE" deb \
            -v cargo-ftp-deb-target:/build/target \
            -v cargo-ftp-deb-cargo:/usr/local/cargo/registry
        return
    fi

    # The key goes inside the .sources file; without it apt refuses the
    # repository and every `apt update` on the user's machine fails.
    if grep -q "@SIGNING_KEY@" "$HERE/packaging/debian/$REPO.sources" \
        && [ -z "${CARGO_FTP_ALLOW_KEYLESS:-}" ]; then
        echo "packaging/debian/$REPO.sources has no key yet: run tools/fetch-repo-files.sh" >&2
        echo "(CARGO_FTP_ALLOW_KEYLESS=1 builds a test package anyway)" >&2
        exit 1
    fi

    if [ -n "${CARGO_FTP_IN_CONTAINER:-}" ]; then
        echo "==> Installing build dependencies"
        apt-get update -qq
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
            build-essential pkg-config dpkg-dev gettext \
            libgtk-4-dev libadwaita-1-dev >/dev/null
    fi

    build_binary

    echo "==> Staging the Debian package"
    local work stage pkg arch deps
    work="$(mktemp -d)"
    stage="$work/payload"
    pkg="$work/$PKG"
    arch="$(dpkg --print-architecture)"
    stage_payload "$stage"
    install -Dm755 "$stage/$PKG" "$pkg/usr/bin/$PKG"
    mkdir -p "$pkg/usr/share"
    cp -a "$stage/share/." "$pkg/usr/share/"
    # The apt repository on cargo.hyprlab.co, the file the site serves at
    # /deb/<repo>.sources (key included), so a package installed from a
    # download keeps updating with the rest of the system. A conffile: a
    # user's edits are kept on upgrade.
    install -Dm644 "$HERE/packaging/debian/$REPO.sources" "$pkg/etc/apt/sources.list.d/$REPO.sources"
    mkdir -p "$pkg/DEBIAN" "$pkg/usr/share/doc/$PKG"
    printf '/etc/apt/sources.list.d/%s.sources\n' "$REPO" > "$pkg/DEBIAN/conffiles"
    {
        printf 'Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n'
        printf 'Upstream-Name: Cargo\nSource: https://github.com/hyprlab/cargo\n\n'
        printf 'Files: *\nCopyright: Hyprlab <hyprlab@proton.me>\nLicense: AGPL-3.0-or-later\n'
        sed 's/^[[:space:]]*$/./; s/^/ /' "$stage/LICENSE"
    } > "$pkg/usr/share/doc/$PKG/copyright"

    # dpkg-shlibdeps turns the libraries the binary links into package names
    # and minimum versions; it wants a source control file to exist.
    mkdir -p "$work/debian"
    printf 'Source: %s\n\nPackage: %s\nArchitecture: any\n' "$PKG" "$PKG" > "$work/debian/control"
    deps="$(cd "$work" && dpkg-shlibdeps -O -e"$pkg/usr/bin/$PKG" 2>/dev/null)"
    deps="${deps#shlibs:Depends=}"
    [ -n "$deps" ] || { echo "dpkg-shlibdeps found no dependencies" >&2; exit 1; }
    # The app's icons are SVG, which GTK reads through a gdk-pixbuf loader
    # that no linked library names: Debian's GTK only recommends it, so an
    # install without recommends draws blank icons. Newer releases load
    # images through glycin instead.
    deps="$deps, librsvg2-common | glycin-loaders"
    local name="Cargo" lead="Cargo is"
    [ "$BETA" = 1 ] && name="Cargo (beta)" && lead="This is the beta of Cargo,"
    cat > "$pkg/DEBIAN/control" <<EOF
Package: $PKG
Version: $PKG_VERSION-1
Section: net
Priority: optional
Architecture: $arch
Maintainer: Hyprlab <hyprlab@proton.me>
Installed-Size: $(du -sk --exclude=DEBIAN "$pkg" | cut -f1)
Depends: $deps
Recommends: gnome-keyring, gnome-sushi
Homepage: https://cargo.hyprlab.co
Description: $name, a file transfer client for GNOME
 $lead a file transfer client
 for FTP, FTPS, SFTP, WebDAV and S3, with local files on the left, the
 server on the right, a transfer queue, a console of every command,
 Synchronize and remote editing.
EOF

    echo "==> dpkg-deb"
    dpkg-deb --build --root-owner-group "$pkg" "$OUT/${PKG}_${PKG_VERSION}-1_${arch}.deb"
    rm -rf "$work"
    echo "==> DEB done"
}

case "$WHAT" in
    rpm) build_rpm ;;
    deb) build_deb ;;
    all) build_rpm; build_deb ;;
esac

[ -n "${CARGO_FTP_IN_CONTAINER:-}" ] && exit 0
echo "==> Packages in $OUT:"
ls -1 "$OUT"
