//! Translations, through gettext.
//!
//! Every user-facing string goes through [`i18n`] (or its plural and
//! placeholder variants), which looks it up in the catalogue for the
//! session's language and falls back to the English source string. The
//! catalogues are compiled from `po/<lang>.po`; `tools/update-pot.sh`
//! regenerates the template (`po/cargo-ftp.pot`) from the source.
//!
//! Placeholders are named: `i18n_f("Deleted {n} items", &[("n", &n)])`, so
//! a translation can reorder them. Plurals go through `ni18n`, which picks
//! the right form for the language rather than an English `s`.

use std::path::{Path, PathBuf};

use gettextrs::LocaleCategory;

/// The beta's catalogues have a name of their own, so the beta and stable
/// packages, installed side by side, never own the same file.
pub const DOMAIN: &str = if cfg!(feature = "beta") { "cargo-ftp-beta" } else { "cargo-ftp" };

/// Bind the text domain. Called once, first thing in `main`, before GTK.
pub fn init() {
    // SAFETY: called at the very start of main, before any other thread
    // exists (setlocale is not thread-safe).
    if gettextrs::setlocale(LocaleCategory::LcAll, "").is_none() {
        // The session's locale is missing from this C library (a Flatpak
        // runtime without its locale extension): C.UTF-8 keeps non-ASCII
        // file names intact in everything the app starts.
        std::env::set_var("LC_ALL", "C.UTF-8");
        gettextrs::setlocale(LocaleCategory::LcAll, "C.UTF-8");
    }
    let Some(dir) = locale_dir() else { return };
    let bound = gettextrs::bindtextdomain(DOMAIN, dir.clone())
        .and_then(|_| gettextrs::bind_textdomain_codeset(DOMAIN, "UTF-8"))
        .and_then(|_| gettextrs::textdomain(DOMAIN));
    match bound {
        Ok(_) => tracing::debug!("translations bound to {}", dir.display()),
        Err(e) => tracing::debug!("translations not bound: {e}"),
    }
}

/// Where the catalogues live: an override for testing, the source tree's
/// own build when running uninstalled, the prefix beside the binary, then
/// the usual system prefixes.
fn locale_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("CARGO_FTP_LOCALEDIR") {
        candidates.push(PathBuf::from(dir));
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("po/.build"));
    let prefix_dir = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("share/locale"))
    });
    if let Some(p) = &prefix_dir {
        candidates.push(p.clone());
    }
    candidates.push(PathBuf::from("/usr/share/locale"));
    candidates
        .iter()
        .find(|dir| has_catalogue(dir))
        .cloned()
        .or(prefix_dir)
}

fn has_catalogue(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path()
            .join("LC_MESSAGES")
            .join(format!("{DOMAIN}.mo"))
            .is_file()
    })
}

/// The translation of `s`, or `s` itself.
pub fn i18n(s: &str) -> String {
    gettextrs::gettext(s)
}

/// The translation of `s` in `context`, for a word whose translation
/// depends on where it is used.
pub fn i18n_c(context: &str, s: &str) -> String {
    gettextrs::pgettext(context, s)
}

/// The plural-aware translation.
pub fn ni18n(singular: &str, plural: &str, n: u32) -> String {
    gettextrs::ngettext(singular, plural, n)
}

/// Translate, then fill `{name}` placeholders from `args`.
pub fn i18n_f(s: &str, args: &[(&str, &str)]) -> String {
    fill(gettextrs::gettext(s), args)
}

/// Plural-aware [`i18n_f`]; `{n}` is not filled in automatically, pass it.
pub fn ni18n_f(singular: &str, plural: &str, n: u32, args: &[(&str, &str)]) -> String {
    fill(gettextrs::ngettext(singular, plural, n), args)
}

/// Mark a string for extraction without translating it here, for tables
/// of literals translated where they are shown.
pub const fn i18n_noop(s: &'static str) -> &'static str {
    s
}

pub fn fill(mut s: String, args: &[(&str, &str)]) -> String {
    for (name, value) in args {
        s = s.replace(&format!("{{{name}}}"), value);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::fill;

    #[test]
    fn fill_replaces_each_named_placeholder() {
        assert_eq!(
            fill("{n} of {total}".into(), &[("n", "3"), ("total", "9")]),
            "3 of 9"
        );
        assert_eq!(fill("{a} {c}".into(), &[("a", "x")]), "x {c}");
    }
}
