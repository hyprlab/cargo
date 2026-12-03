#!/usr/bin/env bash
#
# Point a Flatpak manifest at a release tag and the commit it names.
#
#   tools/pin-manifest.sh v1.0.0-beta.1     # co.hyprlab.Cargo.Beta.yml
#   tools/pin-manifest.sh v1.0.0            # co.hyprlab.Cargo.yml
#
# Run after the tag exists, then commit the result as
# `build(flatpak): pin the beta manifest to v1.0.0-beta.1` (or "the
# manifest" for a stable). The pin cannot be in the tagged commit itself, a
# commit cannot hold its own hash, so it always comes one commit after the
# tag; tools/local-manifest.sh is how the aarch64 CI build goes around that.
#
# The commit is what flatpak-builder checks out and verifies; the tag is
# there for people. A tag moved after the fact then fails the build rather
# than quietly shipping something else.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TAG="${1:?usage: tools/pin-manifest.sh vX.Y.Z[-beta.N]}"
case "$TAG" in
    v*-beta.*) MANIFEST="$ROOT/co.hyprlab.Cargo.Beta.yml" ;;
    v*-*)      echo "only stable and beta tags are built: $TAG" >&2; exit 1 ;;
    v*)        MANIFEST="$ROOT/co.hyprlab.Cargo.yml" ;;
    *)         echo "a tag is vX.Y.Z or vX.Y.Z-beta.N: $TAG" >&2; exit 1 ;;
esac

COMMIT="$(git -C "$ROOT" rev-parse --verify "refs/tags/$TAG^{commit}")"
WANT="$(sed -n 's/^version = "\(.*\)"/\1/p' <(git -C "$ROOT" show "$COMMIT:Cargo.toml") | head -1)"
[ "v$WANT" = "$TAG" ] || { echo "$TAG has version $WANT in its Cargo.toml" >&2; exit 1; }

python3 - "$MANIFEST" "$TAG" "$COMMIT" <<'PY'
import re, sys

path, tag, commit = sys.argv[1:]
manifest = open(path).read()
pinned = re.compile(
    r"(      - type: git\n"
    r"        url: https://github\.com/hyprlab/cargo\.git\n)"
    r"        tag: v[0-9][0-9A-Za-z.-]*\n"
    r"(?:        commit: [0-9a-f]+\n)?"
)
manifest, count = pinned.subn(lambda m: f"{m.group(1)}        tag: {tag}\n        commit: {commit}\n", manifest)
if count != 1:
    raise SystemExit(f"expected exactly one pinned git source in {path}, found {count}")
open(path, "w").write(manifest)
PY
echo "$(basename "$MANIFEST"): $TAG at $COMMIT"
