# Contributing

A report of something wrong, awkward or missing is worth as much as a patch.

## Ways in

- **Report a bug:** open an issue with the version, the distribution and the
  kind of server. For anything the app did over the network, the console's
  **Save As** writes every command and reply (passwords masked); attaching it
  usually settles the question.
- **Suggest a feature:** describe what you are trying to do, rather than the
  control you imagine.
- **Translate:** no Rust needed; [po/README.md](../po/README.md) has the steps
  for a new language and for updating one.
- **Code:** send a pull request; see below.
- **Security:** report privately, following [SECURITY.md](SECURITY.md).

## Pull requests

- Branch from `main` and keep the change to one subject.
- Build it and run it before opening the PR ([BUILDING.md](BUILDING.md)).
- Comments say *why*, not *what*. User-facing strings go through `i18n()`.
- New or changed strings mean the template and the translators' files need a
  refresh: `tools/update-pot.sh`.
- Keep a source file at or around 1000 lines; split by concern into a
  submodule before it grows past that.
- Protocol work runs on the tokio runtime; the GTK main thread never waits on
  the network or the disk.
- Every command and reply goes to the console; passwords never do.
- By opening a pull request you agree your contribution ships under the
  [AGPL-3.0-or-later](../LICENSE).

## Commits

Subjects follow [Conventional Commits](https://www.conventionalcommits.org):
`type(area): summary`, such as `fix(ftp): resume a stalled upload`. The type
is one of `feat`, `fix`, `perf`, `refactor`, `docs`, `build`, `ci`, `test`,
`style`, `chore` or `revert`; the area is the part of the app the change is
in. Keep the subject to 72 characters, lower case after the colon, with no
full stop.

The body is optional. When there is one, it says in a few lines why the change
exists, in factual language with no marketing, no emoji and no em dashes, and
stays under 100 words. Write each paragraph as a single line. Trailers are for
people: a `Co-Authored-By:` line credits somebody whose work is in the commit,
not the tools anyone wrote it with; the README's
[AI notice](../README.md#ai-notice) covers that for the repository as a whole.
`tools/git-hooks/commit-msg` checks all of this; point a clone at the hooks
with `git config core.hooksPath tools/git-hooks`.

## Documentation

Documentation lives in `docs/`, one subject per file, and the
[README](../README.md) is the front door. A change that documents something
goes where that something already lives:

| What you have | Where it goes |
| --- | --- |
| A feature worth pitching | [FEATURES.md](FEATURES.md) |
| How to set something up, or use it | [DOCUMENTATION.md](DOCUMENTATION.md) |
| A keyboard change | [KEYBOARD_SHORTCUTS.md](KEYBOARD_SHORTCUTS.md) |
| A package or install caveat | [INSTALLING.md](INSTALLING.md) |
| A build dependency or step | [BUILDING.md](BUILDING.md) |
| Credit | [`data/CONTRIBUTORS`](../data/CONTRIBUTORS) or [`data/TRANSLATORS`](../data/TRANSLATORS) for the name, [CREDITS.md](CREDITS.md) for the work |
| What changed in a release | [CHANGELOG.md](../CHANGELOG.md) and [RELEASE_NOTES.md](RELEASE_NOTES.md) |
| Artwork | `data/repo/` (`docs/` holds Markdown only) |

The prose is factual and plain: no marketing, no emoji, and no em dashes.
A new page belongs in [docs/README.md](README.md)'s index, and
`python3 tools/check-docs.py` checks all of this, links and anchors included.
Run it after touching any `.md`.

## Releases

Notes for each release are a short list of new features, fixes and
translations, one line each; the format is in [RELEASING.md](RELEASING.md).
