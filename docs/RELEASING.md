# Releasing

## Versions

Cargo follows [Semantic Versioning 2.0.0](https://semver.org) strictly:

- **Major** for anything an existing install cannot carry over: a settings or
  sites format an older version cannot read, a removed feature or protocol, a
  changed app ID.
- **Minor** for new features that change nothing already there.
- **Patch** for fixes only.

A beta is `X.Y.0-beta.N`. A published version is never published again with
different contents; a mistake is fixed in a new version. No user-facing
string changes between the beta that becomes a stable release and that
release, so translators can finish.

## The notes

A release page is the version's section of [RELEASE_NOTES.md](RELEASE_NOTES.md)
and a compare link, nothing else:

```
## What's new in 0.2.0

### New features:

- Bandwidth limit for transfers - (#12)

### Fixes:

- uploads to IIS stopping at 2 GB - (#15)

### Translations:

- German by @someone
```

- Three groups, in that order, each an H3 heading: `### New features:`,
  `### Fixes:`, `### Translations:`. Leave out a group the release has
  nothing for.
- One line per item: name the thing, then ` - (#issue)` where there is one.
  A feature starts with a capital; a fix is the problem it fixes, in lower
  case. How it works and why belong in [CHANGELOG.md](../CHANGELOG.md).
- No bold, no other headings inside the section, no paragraphs, no needless
  commas.
- An @ link is for the people whose code, artwork or translation is in the
  release. Somebody who reported a bug or asked for a feature is named
  without one.

Every release, betas and patches included, gets a section here and an entry in
`CHANGELOG.md`.

## Before the tag

`python3 tools/check-docs.py` and `cargo test` pass, the version in
`Cargo.toml` and the metainfo's `<releases>` match the tag, `Cargo.lock` is
committed, and the app has been built and run from the tag's source. Run
`tools/fetch-repo-files.sh` and commit any change, so the packages carry the
repository files the site serves.

## Shipping

1. Push an annotated tag, `vX.Y.Z-beta.N` for a beta. It starts the aarch64
   Flatpak, RPM and DEB builds and both AppImages on GitHub's runners.
2. `tools/pin-manifest.sh vX.Y.Z-beta.N`, committed as
   `build(flatpak): pin the beta manifest to vX.Y.Z-beta.N`.
3. The x86_64 builds, from the tag: `tools/build-flatpak.sh --beta` and
   `tools/build-packages.sh all`, each checked with `tools/check-package.sh`.
4. When the runners are done, `tools/import-arm64.sh vX.Y.Z-beta.N` and the
   AppImage artifacts (`gh run download`).
5. A GitHub prerelease with the notes from `RELEASE_NOTES.md` and every file.
6. Every file to the beta channel at cargo.hyprlab.co: the `.flatpak`
   bundles through Flatout's `POST /api/v1/releases`, the RPMs, DEBs and
   AppImages through `POST /api/v1/packages`. Flatout signs them.
7. Check `flatpak remote-info`, `dnf` and `apt` against the site, and the
   download links.

A stable release uses `vX.Y.Z`, the manifest without `--beta`, a normal
GitHub release and the stable channel.
