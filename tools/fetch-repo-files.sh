#!/usr/bin/env bash
#
# Refresh packaging/fedora/cargo{,-beta}.repo and
# packaging/debian/cargo{,-beta}.sources from the Flatout server.
#
#   tools/fetch-repo-files.sh                # from https://cargo.hyprlab.co
#   CARGO_FTP_SITE=https://… tools/fetch-repo-files.sh
#
# The RPM and the Debian package carry these files so that a package
# installed from a download keeps updating with the rest of the system. They
# have to be the files the site serves, byte for byte, or the package and a
# user who added the repository by hand would disagree about its contents.
#
# Flatout serves a channel's .repo and .sources only once a package is
# published on that channel, but the signing key from the start. So a file
# the server has is taken as it is, and one it does not have yet is written
# the way Flatout writes it (flatout/serve.py), around the key it serves.
# Run again after the first publish on each channel: git diff then shows
# nothing if the two agree.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SITE="${CARGO_FTP_SITE:-https://cargo.hyprlab.co}"
REMOTE="cargo"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

curl -fsS "$SITE/rpm/$REMOTE.asc" -o "$WORK/key.asc" \
    || { echo "the site serves no signing key at $SITE/rpm/$REMOTE.asc yet" >&2; exit 1; }
grep -q "BEGIN PGP PUBLIC KEY BLOCK" "$WORK/key.asc" \
    || { echo "$SITE/rpm/$REMOTE.asc is not an armored key" >&2; exit 1; }

fetch_or_write() { # url, destination, writer function
    if curl -fsS "$1" -o "$WORK/served" 2>/dev/null; then
        cp "$WORK/served" "$2"
        echo "fetched  $2"
    else
        "$3" > "$2"
        echo "written  $2 (not served yet)"
    fi
}

repo_file() { # channel, suffix, title
    printf '%s\n' "[$REMOTE$2]" "name=$3" "baseurl=$SITE/rpm/$1/" "enabled=1" "gpgcheck=1" \
        "repo_gpgcheck=1" "gpgkey=$SITE/rpm/$REMOTE.asc" "metadata_expire=1d"
}

# The key goes inside the .sources file as deb822 continuation lines, as
# Flatout writes it: the armor trimmed of its surrounding blank lines, each
# line indented, the blank one inside it written " .".
python3 - "$WORK/key.asc" <<'PY'
import sys
path = sys.argv[1]
lines = open(path).read().strip().splitlines()
open(path, "w").write("".join(" " + (l if l.strip() else ".") + "\n" for l in lines))
PY

sources_file() { # channel, title
    printf '%s\n' "# $2, from $SITE/" "Types: deb" "URIs: $SITE/deb" "Suites: $1" \
        "Components: main" "Signed-By:"
    cat "$WORK/key.asc"
}

stable_repo()    { repo_file stable "" "Cargo"; }
beta_repo()      { repo_file beta -beta "Cargo (beta)"; }
stable_sources() { sources_file stable "Cargo"; }
beta_sources()   { sources_file beta "Cargo (beta)"; }

fetch_or_write "$SITE/rpm/$REMOTE.repo"         "$ROOT/packaging/fedora/$REMOTE.repo"         stable_repo
fetch_or_write "$SITE/rpm/$REMOTE-beta.repo"    "$ROOT/packaging/fedora/$REMOTE-beta.repo"    beta_repo
fetch_or_write "$SITE/deb/$REMOTE.sources"      "$ROOT/packaging/debian/$REMOTE.sources"      stable_sources
fetch_or_write "$SITE/deb/$REMOTE-beta.sources" "$ROOT/packaging/debian/$REMOTE-beta.sources" beta_sources

git -C "$ROOT" diff --stat -- packaging/fedora packaging/debian
