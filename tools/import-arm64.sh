#!/usr/bin/env bash
#
# Fetch the aarch64 builds made by .github/workflows/build-arm64.yml: the
# Flatpak as a bundle, and the RPM and the Debian package as they are.
#
#   tools/import-arm64.sh v1.0.0-beta.1      # a tag (default: the current version)
#   tools/import-arm64.sh --run 12345        # a specific workflow run id
#
# Output lands in packaging/out/, beside the x86_64 builds:
#   Cargo-aarch64.flatpak, Cargo-Beta-aarch64.flatpak
#   cargo-ftp[-beta]-<ver>-1.fc44.aarch64.rpm
#   cargo-ftp[-beta]_<ver>-1_arm64.deb
#
# CI never signs anything and neither does this: Flatout signs the Flatpak,
# the RPM and the Debian package when each is published. The bundle carries
# Flatout's public key and the repository's address all the same, so a bundle
# installed by hand adds the remote and keeps updating from it; the key is
# fetched from the site, the one place it is published.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

SITE="${CARGO_FTP_SITE:-https://cargo.hyprlab.co}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="$ROOT/packaging/out"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ "${1:-}" = "--run" ]; then
    RUN_ID="${2:?run id required}"
else
    TAG="${1:-v$VERSION}"
    # The newest successful run of the workflow for that tag.
    RUN_ID="$(gh run list --repo hyprlab/cargo --workflow build-arm64.yml \
        --branch "$TAG" --status success --limit 1 --json databaseId \
        --jq '.[0].databaseId')"
    [ -n "$RUN_ID" ] || { echo "no successful aarch64 build for $TAG" >&2; exit 1; }
    echo "using workflow run $RUN_ID for $TAG"
fi

curl -fsS "$SITE/flatpak/cargo.gpg" -o "$WORK/cargo.gpg" \
    || { echo "the site serves no signing key at $SITE/flatpak/cargo.gpg" >&2; exit 1; }

gh run download "$RUN_ID" --repo hyprlab/cargo --dir "$WORK/run" \
    --name cargo-aarch64-repo --name cargo-aarch64-rpm --name cargo-arm64-deb
tar xzf "$WORK/run/cargo-aarch64-repo/cargo-aarch64-repo.tar.gz" -C "$WORK"
SRC="$WORK/repo-aarch64"

# The repo holds one app on one branch: the beta's, or the stable's.
REF="$(ostree --repo="$SRC" refs | grep '^app/' | head -1)"
case "$REF" in
    app/co.hyprlab.Cargo.Beta/aarch64/beta) APP_ID=co.hyprlab.Cargo.Beta; BRANCH=beta; BUNDLE=Cargo-Beta-aarch64.flatpak ;;
    app/co.hyprlab.Cargo/aarch64/stable)    APP_ID=co.hyprlab.Cargo;      BRANCH=stable; BUNDLE=Cargo-aarch64.flatpak ;;
    *) echo "unexpected ref in the CI repo: ${REF:-none}" >&2; exit 1 ;;
esac

mkdir -p "$OUT"
flatpak build-bundle --arch=aarch64 "$SRC" "$OUT/$BUNDLE" \
    "$APP_ID" "$BRANCH" \
    --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    --repo-url="$SITE/repo/" \
    --gpg-keys="$WORK/cargo.gpg"
cp "$WORK"/run/cargo-aarch64-rpm/*.rpm "$WORK"/run/cargo-arm64-deb/*.deb "$OUT/"

echo
echo "from run $RUN_ID ($REF):"
ls -lh "$OUT/$BUNDLE" "$OUT"/*aarch64.rpm "$OUT"/*_arm64.deb
