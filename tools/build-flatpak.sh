#!/usr/bin/env bash
#
# Build the x86_64 Flatpak bundle for Flatout.
#
#   tools/build-flatpak.sh            # the pinned tag of co.hyprlab.Cargo.yml
#   tools/build-flatpak.sh --beta     # the pinned tag of co.hyprlab.Cargo.Beta.yml
#   tools/build-flatpak.sh --beta --local
#                                     # the working tree (tools/local-manifest.sh)
#
# Output: packaging/out/Cargo-x86_64.flatpak or Cargo-Beta-x86_64.flatpak.
# The aarch64 bundle comes from CI through tools/import-arm64.sh.
#
# The build goes into an unsigned repository under dist/: Flatout signs what
# it publishes, and the signing key never leaves it. The bundle carries the
# key's public half and the repository's address, fetched from the site, so a
# bundle installed by hand keeps updating from cargo.hyprlab.co.
#
# cargo-sources.json has to match Cargo.lock: it is regenerated here
# whenever the lock file is newer.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
SITE="${CARGO_FTP_SITE:-https://cargo.hyprlab.co}"
GENERATOR="${CARGO_FTP_CARGO_GENERATOR:-flatpak run --command=flatpak-cargo-generator org.flatpak.Builder}"

APP_ID=co.hyprlab.Cargo
BRANCH=stable
NAME=Cargo
LOCAL=0
for arg in "$@"; do
    case "$arg" in
        --beta)  APP_ID=co.hyprlab.Cargo.Beta; BRANCH=beta; NAME=Cargo-Beta ;;
        --local) LOCAL=1 ;;
        *)       echo "usage: $0 [--beta] [--local]" >&2; exit 1 ;;
    esac
done

MANIFEST="$ROOT/$APP_ID.yml"
mkdir -p dist packaging/out
if [ "$LOCAL" = 1 ]; then
    MANIFEST="$(tools/local-manifest.sh "$ROOT/dist/$APP_ID.local.yml" "$ROOT/$APP_ID.yml")"
elif ! grep -q "^        commit: " "$ROOT/$APP_ID.yml"; then
    echo "$APP_ID.yml is not pinned to a commit yet: run tools/pin-manifest.sh <tag>" >&2
    exit 1
fi

if [ ! -s cargo-sources.json ] || [ Cargo.lock -nt cargo-sources.json ]; then
    echo "==> Vendoring the crate sources"
    $GENERATOR Cargo.lock -o cargo-sources.json
fi

mkdir -p dist packaging/out
curl -fsS "$SITE/flatpak/cargo.gpg" -o dist/cargo.gpg \
    || { echo "the site serves no signing key at $SITE/flatpak/cargo.gpg" >&2; exit 1; }

echo "==> flatpak-builder ($APP_ID, branch $BRANCH)"
flatpak-builder --user --force-clean --disable-rofiles-fuse \
    --state-dir="$ROOT/.flatpak-builder" \
    --repo="$ROOT/dist/repo" --default-branch="$BRANCH" \
    --mirror-screenshots-url=https://dl.flathub.org/media \
    "$ROOT/dist/build-dir-$BRANCH" "$MANIFEST"

flatpak build-bundle --arch=x86_64 "$ROOT/dist/repo" "packaging/out/$NAME-x86_64.flatpak" \
    "$APP_ID" "$BRANCH" \
    --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    --repo-url="$SITE/repo/" \
    --gpg-keys="$ROOT/dist/cargo.gpg"

ls -lh "packaging/out/$NAME-x86_64.flatpak"
