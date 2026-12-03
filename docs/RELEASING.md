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
`Cargo.toml` and the metainfo's `<releases>` match the tag, and the app has
been built and run from the tag's source.
