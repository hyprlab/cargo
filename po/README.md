# Translating Cargo

Cargo's interface text is translated with gettext. Everything a translator
needs is in this directory, on the `main` branch; no Rust knowledge is
required, and no source file has to be touched. English is the only language
so far.

## Adding a language

1. Create `<lang>.po` from the template, `cargo-ftp.pot`
   ([download](https://raw.githubusercontent.com/hyprlab/cargo/main/po/cargo-ftp.pot)),
   where `<lang>` is the language code (`de` for German, `es` for Spanish,
   `pt_BR` for Brazilian Portuguese; add a region only when it matters):

       msginit --locale=de --input=cargo-ftp.pot --output=de.po

   or open the template in Poedit or Gtranslator, pick the language when
   asked, and save it as `de.po`.
2. Translate as much as you like. An empty string shows in English, and the
   rest is split into files in `todo/` once the language is in.
3. Check it compiles: `msgfmt --check de.po -o /dev/null`, or Poedit's
   Validate.
4. Send `de.po` as a pull request to `main`, with the language code added to
   `LINGUAS` (one per line). You can also attach it to an
   [issue](https://github.com/hyprlab/cargo/issues),
   renamed to `de.po.txt` since GitHub accepts no `.po`.

## Updating a language

There is no need to work through the whole `<lang>.po`. The strings a language
still needs are in `todo/`, in files of at most 100: `todo/de-1.po`,
`todo/de-2.po` and so on. A language with no file there is complete.

1. Download any of your language's files from `todo/` in
   [`po/` on GitHub](https://github.com/hyprlab/cargo/tree/main/po). One is
   enough: they don't depend on each other.
2. Fill in the empty `msgstr` lines, in [Poedit](https://poedit.net),
   Gtranslator or a text editor. Leave the `msgid` lines as they are, since
   that is how a translation finds its string. See
   [What to keep](#what-to-keep).
3. Send back only that file, under the same name, as a pull request to `main`.
   No Git is needed: open the file on GitHub, choose the pencil, replace the
   text with yours and propose the change. It is merged into `<lang>.po` for
   you. Strings left empty are asked for again.

To correct a translation that is already there, edit `<lang>.po` itself.

## What to keep

- Keep the `{placeholders}` exactly as they are (they are filled in when the
  app runs), but move them around to suit the language.
- Strings with two forms are plurals, like "1 item" and "3 items". Give as many
  forms as the language uses; Poedit shows the right number of slots once the
  language is picked.
- Labels for settings and buttons can be short. The longer strings are
  explanations under a setting.
- Protocol and product names (FTP, SFTP, WebDAV, S3) stay as they are.
- Leave anything uncertain empty. It is asked for again.

## Trying a translation in the app

From a source checkout, with gettext installed:

    tools/po-todo.sh merge de-1.po     # a file from todo/, into de.po
    tools/build-locale.sh              # compiles po/*.po for a source-tree run
    LANG=de_DE.UTF-8 ./target/debug/cargo-ftp

The app follows the desktop's language.

## For maintainers

`tools/update-pot.sh` regenerates `cargo-ftp.pot` from the source (through
`xtr`, the Rust-aware xgettext: `cargo install xtr`), then refreshes every `.po` and
the files in `todo/` against it. Run it whenever strings change and before a
release, so translators see the current set. A string whose English changed is
asked for again with an empty slot, and one the app no longer uses is removed:
the Git history has the old translation.

`tools/po-todo.sh merge de-1.po de-2.po` puts files a translator sent back into
`de.po` and takes those strings out of `todo/`. It accepts a whole `de.po` as
well, never replaces a translation with an empty one, and lists any string
that matches nothing in the app.

In the code, user-facing strings go through the helpers in `src/i18n.rs`:
`i18n("...")`, `i18n_c` for a word that depends on where it is used, `ni18n`
for plurals, `i18n_f` / `ni18n_f` for named placeholders, and `i18n_noop` for
tables of literals translated where they are shown.
