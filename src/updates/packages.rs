//! RPM and DEB installs: the newest Cargo in the repository this computer
//! already takes it from. Each package puts its channel's repository in
//! place (packaging/), the beta's its own, so reading it answers what is
//! newer from the same index dnf and apt read. Installing stays with them,
//! since it needs the administrator.

use std::io::Read;

use super::version::Version;
use super::PACKAGE;

/// The repository file this channel's RPM installs.
const RPM_REPO: &str = if cfg!(feature = "beta") {
    "/etc/yum.repos.d/cargo-beta.repo"
} else {
    "/etc/yum.repos.d/cargo.repo"
};
/// The sources file this channel's DEB installs.
const DEB_SOURCES: &str = if cfg!(feature = "beta") {
    "/etc/apt/sources.list.d/cargo-beta.sources"
} else {
    "/etc/apt/sources.list.d/cargo.sources"
};

/// An index larger than this is not one of ours.
const INDEX_LIMIT: usize = 32 << 20;

/// Whether the RPM, which carries the dnf repository, is installed.
pub(super) fn is_rpm() -> bool {
    std::path::Path::new(RPM_REPO).is_file()
}

/// Whether the DEB, which carries the apt source, is installed.
pub(super) fn is_deb() -> bool {
    std::path::Path::new(DEB_SOURCES).is_file()
}

/// The repository file to read: in a debug build, one named by
/// CARGO_FTP_UPDATES_REPO, to try the check on a computer without the
/// package.
fn repo_file(installed: &str) -> String {
    let path = std::env::var("CARGO_FTP_UPDATES_REPO")
        .ok()
        .filter(|_| cfg!(debug_assertions))
        .unwrap_or_else(|| installed.to_string());
    std::fs::read_to_string(&path).unwrap_or_default()
}

/// The newest version in the enabled dnf repositories.
pub(super) async fn newest_rpm() -> Result<Option<Version>, String> {
    let mut newest = None;
    let mut errors = Vec::new();
    for base in rpm_base_urls(&repo_file(RPM_REPO)) {
        match rpm_versions(&base).await {
            Ok(found) => newest = newest.max(found.into_iter().max()),
            Err(e) => errors.push(e),
        }
    }
    settle(newest, errors)
}

/// The newest version in the enabled apt suites.
pub(super) async fn newest_deb() -> Result<Option<Version>, String> {
    let mut newest = None;
    let mut errors = Vec::new();
    for (uri, suite) in deb_suites(&repo_file(DEB_SOURCES)) {
        match deb_versions(&uri, &suite, deb_arch()).await {
            Ok(found) => newest = newest.max(found.into_iter().max()),
            Err(e) => errors.push(e),
        }
    }
    settle(newest, errors)
}

/// One repository answering is enough; none answering is an error.
fn settle(newest: Option<Version>, errors: Vec<String>) -> Result<Option<Version>, String> {
    match (newest, errors.into_iter().next()) {
        (None, Some(e)) => Err(e),
        (newest, _) => Ok(newest),
    }
}

/// apt's name for this machine's architecture.
pub(super) fn deb_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// The `baseurl` of every section that dnf would read: a section is on
/// unless it says `enabled=0`.
fn rpm_base_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut base: Option<String> = None;
    let mut enabled = true;
    let mut flush = |base: &mut Option<String>, enabled: &mut bool| {
        if let Some(b) = base.take().filter(|_| *enabled) {
            out.push(b);
        }
        *enabled = true;
    };
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            flush(&mut base, &mut enabled);
        } else if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "baseurl" => base = Some(value.trim().trim_end_matches('/').to_string()),
                "enabled" => enabled = !matches!(value.trim(), "0" | "false" | "no"),
                _ => {}
            }
        }
    }
    flush(&mut base, &mut enabled);
    out
}

/// Every version of this package in one dnf repository for this
/// architecture: repomd.xml names the primary index, which lists them.
async fn rpm_versions(base: &str) -> Result<Vec<Version>, String> {
    let repomd = fetch_text(&format!("{base}/repodata/repomd.xml")).await?;
    let primary = primary_href(&repomd).ok_or_else(|| format!("{base}: no primary index"))?;
    let gz = super::fetch(&format!("{base}/{primary}"), INDEX_LIMIT).await?;
    let mut xml = String::new();
    flate2::read::GzDecoder::new(gz.as_slice())
        .take(INDEX_LIMIT as u64)
        .read_to_string(&mut xml)
        .map_err(|e| format!("{base}: {e}"))?;
    Ok(rpm_primary_versions(&xml, std::env::consts::ARCH))
}

fn primary_href(repomd: &str) -> Option<String> {
    repomd
        .split("<data ")
        .find(|d| d.starts_with("type=\"primary\""))
        .and_then(|d| attr(d, "<location", "href"))
}

fn rpm_primary_versions(xml: &str, arch: &str) -> Vec<Version> {
    let name = format!("<name>{PACKAGE}</name>");
    let arch = format!("<arch>{arch}</arch>");
    xml.split("<package ")
        .skip(1)
        .filter(|p| p.contains(&name) && p.contains(&arch))
        .filter_map(|p| attr(p, "<version", "ver"))
        .filter_map(|v| Version::parse(&v))
        .collect()
}

/// The value of `name="…"` in the first `tag` of `text`.
fn attr(text: &str, tag: &str, name: &str) -> Option<String> {
    let start = text.find(tag)?;
    let end = start + text[start..].find('>')?;
    let element = &text[start..end];
    let key = format!(" {name}=\"");
    let from = element.find(&key)? + key.len();
    let len = element[from..].find('"')?;
    Some(element[from..from + len].to_string())
}

/// Each (URI, suite) of a deb822 sources file that apt would read: a
/// stanza is on unless it says `Enabled: no`.
fn deb_suites(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for stanza in text.split("\n\n") {
        let mut uris = Vec::new();
        let mut suites = Vec::new();
        let mut enabled = true;
        for line in stanza.lines() {
            // A continuation line (the key in Signed-By) or a comment.
            if line.starts_with([' ', '\t', '#']) {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let words = || value.split_whitespace().map(str::to_string);
            match key.trim().to_ascii_lowercase().as_str() {
                "uris" => uris.extend(words()),
                "suites" => suites.extend(words()),
                "enabled" => enabled = !value.trim().eq_ignore_ascii_case("no"),
                _ => {}
            }
        }
        if enabled {
            for uri in &uris {
                for suite in &suites {
                    out.push((uri.trim_end_matches('/').to_string(), suite.clone()));
                }
            }
        }
    }
    out
}

/// Every version of this package in one apt suite for this architecture.
pub(super) async fn deb_versions(uri: &str, suite: &str, arch: &str) -> Result<Vec<Version>, String> {
    let index = fetch_text(&format!("{uri}/dists/{suite}/main/binary-{arch}/Packages")).await?;
    Ok(deb_index_versions(&index))
}

fn deb_index_versions(index: &str) -> Vec<Version> {
    let package = format!("Package: {PACKAGE}");
    index
        .split("\n\n")
        .filter(|p| p.lines().any(|l| l.trim_end() == package))
        .filter_map(|p| p.lines().find_map(|l| l.strip_prefix("Version:")))
        .filter_map(Version::parse_deb)
        .collect()
}

async fn fetch_text(url: &str) -> Result<String, String> {
    String::from_utf8(super::fetch(url, INDEX_LIMIT).await?).map_err(|e| format!("{url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dnf_reads_the_channel_repository() {
        let stable = include_str!("../../packaging/fedora/cargo.repo");
        let beta = include_str!("../../packaging/fedora/cargo-beta.repo");
        assert_eq!(rpm_base_urls(stable), ["https://cargo.hyprlab.co/rpm/stable"]);
        assert_eq!(rpm_base_urls(beta), ["https://cargo.hyprlab.co/rpm/beta"]);
        assert!(rpm_base_urls(&stable.replace("enabled=1", "enabled=0")).is_empty());
    }

    #[test]
    fn apt_reads_the_channel_suite() {
        let stable = include_str!("../../packaging/debian/cargo.sources");
        let beta = include_str!("../../packaging/debian/cargo-beta.sources");
        assert_eq!(deb_suites(stable), [("https://cargo.hyprlab.co/deb".to_string(), "stable".to_string())]);
        assert_eq!(deb_suites(beta)[0].1, "beta");
        let off = stable.replace("Components: main", "Components: main\nEnabled: no");
        assert!(deb_suites(&off).is_empty());
    }

    #[test]
    fn indexes_give_the_versions_of_this_package_alone() {
        let other = if PACKAGE == "cargo-ftp" { "cargo-ftp-beta" } else { "cargo-ftp" };
        let index = format!(
            "Package: {PACKAGE}\nVersion: 1.1.1-1\nArchitecture: amd64\n\n\
             Package: {other}\nVersion: 9.0.0-1\n\n\
             Package: {PACKAGE}\nVersion: 1.2.0~beta.2-1\n"
        );
        let found = deb_index_versions(&index);
        assert_eq!(found.into_iter().max().unwrap().display(), "1.2.0-beta.2");

        let xml = format!(
            r#"<metadata><package type="rpm"><name>{PACKAGE}</name><arch>x86_64</arch>
            <version epoch="0" ver="1.1.1" rel="1.fc44"/></package>
            <package type="rpm"><name>{PACKAGE}</name><arch>aarch64</arch>
            <version epoch="0" ver="3.0.0" rel="1.fc44"/></package>
            <package type="rpm"><name>{other}</name><arch>x86_64</arch>
            <version epoch="0" ver="9.0.0" rel="1.fc44"/></package></metadata>"#
        );
        let found = rpm_primary_versions(&xml, "x86_64");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].display(), "1.1.1");

        let repomd = r#"<repomd><data type="filelists"><location href="repodata/f.xml.gz"/></data>
            <data type="primary"><location href="repodata/p-primary.xml.gz"/></data></repomd>"#;
        assert_eq!(primary_href(repomd).as_deref(), Some("repodata/p-primary.xml.gz"));
    }
}
