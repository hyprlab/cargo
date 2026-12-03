#!/usr/bin/env bash
#
# Install a built package on a clean system and check it is whole.
#
#   tools/check-package.sh packaging/out/cargo-ftp-1.0.0-1.fc44.x86_64.rpm
#   tools/check-package.sh packaging/out/cargo-ftp-beta_1.0.0~beta.1-1_amd64.deb
#
# From the host this runs itself in a fresh container of the release the
# package was built for (Fedora 44, Debian 13); in CI's containers of the
# same, it checks in place. The package is installed by the system's own
# package manager, so its dependencies have to resolve from the
# distribution alone, then:
#
#   - the binary is for this machine and no library it links is missing,
#   - the launcher passes desktop-file-validate and the metainfo
#     appstreamcli validate, as a software centre would read them,
#   - the launcher runs the installed binary and names an installed icon.
#
# The app is not started: it needs a display and a session bus, and what
# could go wrong at that point is the app's, not the package's.
set -euo pipefail

FILE="${1:?usage: tools/check-package.sh PACKAGE}"
FILE="$(cd "$(dirname "$FILE")" && pwd)/$(basename "$FILE")"
case "$FILE" in
    *.rpm) IMAGE="${CARGO_FTP_RPM_CHECK_IMAGE:-registry.fedoraproject.org/fedora:44}" ;;
    *.deb) IMAGE="${CARGO_FTP_DEB_CHECK_IMAGE:-docker.io/library/debian:trixie}" ;;
    *)     echo "not an .rpm or a .deb: $FILE" >&2; exit 1 ;;
esac

if [ -z "${CARGO_FTP_IN_CONTAINER:-}" ]; then
    echo "==> Checking $(basename "$FILE") in a clean $IMAGE (podman)"
    exec podman run --rm --security-opt label=disable \
        -e CARGO_FTP_IN_CONTAINER=1 \
        -v "$FILE":/pkg/"$(basename "$FILE")":ro \
        -v "$(cd "$(dirname "$0")" && pwd)/check-package.sh":/check-package.sh:ro \
        "$IMAGE" bash /check-package.sh /pkg/"$(basename "$FILE")"
fi

case "$FILE" in
    *.rpm)
        name="$(rpm -qp --qf '%{NAME}' "$FILE")"
        dnf install -y -q "$FILE" file desktop-file-utils appstream >/dev/null
        rpm -q "$name"
        ;;
    *.deb)
        name="$(dpkg-deb -f "$FILE" Package)"
        apt-get update -qq
        # --no-install-recommends: what the package depends on has to be
        # enough on its own.
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
            "$FILE" file desktop-file-utils appstream >/dev/null
        dpkg -s "$name" | grep -q '^Status: install ok installed'
        echo "$name $(dpkg-query -W -f '${Version}' "$name") installed"
        ;;
esac

case "$name" in
    cargo-ftp-beta) app_id=co.hyprlab.Cargo.Beta ;;
    *)              app_id=co.hyprlab.Cargo ;;
esac
bin="/usr/bin/$name"
desktop="/usr/share/applications/$app_id.desktop"
metainfo="/usr/share/metainfo/$app_id.metainfo.xml"

file -L "$bin" | tee /dev/stderr | grep -q "$(uname -m | sed 's/x86_64/x86-64/; s/aarch64/ARM aarch64/')"
if ldd "$bin" | grep 'not found'; then
    echo "missing libraries" >&2
    exit 1
fi
desktop-file-validate "$desktop"
appstreamcli validate --no-net "$metainfo"
grep -qx "Exec=$name" "$desktop" || { echo "the launcher does not run $name" >&2; exit 1; }
grep -qx "Icon=$app_id" "$desktop" || { echo "the launcher names another icon" >&2; exit 1; }
test -f "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
test -f "/usr/share/icons/hicolor/symbolic/apps/$app_id-symbolic.svg"
# Its own channel's repository, and not the other's.
repo=cargo
[ "$name" = cargo-ftp-beta ] && repo=cargo-beta
case "$FILE" in
    *.rpm) test -f "/etc/yum.repos.d/$repo.repo" ;;
    *.deb) test -f "/etc/apt/sources.list.d/$repo.sources" ;;
esac
echo "    repository: $repo"
echo "==> $name is whole"
