//! Which SSH host keys the app trusts.
//!
//! Two OpenSSH-format files are consulted: the app's own, which is the only
//! one ever written, and the user's `~/.ssh/known_hosts`, read only, so a
//! server already trusted from the terminal is trusted here too. russh's
//! known_hosts reader handles plain, comma-separated and hashed (`|1|`)
//! host fields.

use std::path::{Path, PathBuf};

use russh::keys::{HashAlg, PublicKey};

/// What the known hosts files say about a server's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Known,
    /// No key of this type was recorded for the host.
    Unknown,
    /// A different key of the same type was recorded: either the server was
    /// reinstalled or someone is in the middle.
    Changed,
}

/// The app's own known hosts file, created on first write.
pub fn app_file() -> PathBuf {
    crate::paths::data_dir().join("known_hosts")
}

/// The user's OpenSSH known hosts file, never written to.
pub fn user_file() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".ssh").join("known_hosts"))
}

/// Both files, the app's first.
pub fn files() -> Vec<PathBuf> {
    let mut v = vec![app_file()];
    v.extend(user_file());
    v
}

/// The host field OpenSSH writes: the bare name on port 22, `[name]:port`
/// otherwise. Host names compare in lower case, as OpenSSH does.
pub fn host_field(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

/// `SHA256:base64`, as `ssh-keygen -l` prints it.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Every key recorded for the host in `files`.
pub fn recorded_keys(host: &str, port: u16, files: &[PathBuf]) -> Vec<PublicKey> {
    let host = host.to_ascii_lowercase();
    let mut keys = Vec::new();
    for file in files {
        match russh::keys::known_hosts::known_host_keys_path(&host, port, file) {
            Ok(found) => keys.extend(found.into_iter().map(|(_, k)| k)),
            // One unreadable line spoils the whole file for russh's reader;
            // treat that file as silent rather than failing the connection.
            Err(e) => tracing::debug!("skipping {}: {e}", file.display()),
        }
    }
    keys
}

pub fn verdict(key: &PublicKey, recorded: &[PublicKey]) -> Verdict {
    if recorded.iter().any(|k| k.key_data() == key.key_data()) {
        Verdict::Known
    } else if recorded.iter().any(|k| k.algorithm() == key.algorithm()) {
        Verdict::Changed
    } else {
        Verdict::Unknown
    }
}

/// Record `key` for the host in `path`, replacing any key of the same type
/// recorded for it before.
pub fn remember(path: &Path, host: &str, port: u16, key: &PublicKey) -> std::io::Result<()> {
    let field = host_field(host, port);
    let existing = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut out = String::with_capacity(existing.len() + 128);
    for line in existing.lines() {
        if let Some(kept) = without_host(line, &field, key) {
            out.push_str(&kept);
            out.push('\n');
        }
    }
    let key_text = PublicKey::new(key.key_data().clone(), "")
        .to_openssh()
        .map_err(std::io::Error::other)?;
    out.push_str(&field);
    out.push(' ');
    out.push_str(key_text.trim());
    out.push('\n');
    crate::paths::write_atomic(path, out.as_bytes())
}

/// `line` with `field` taken out of its host list when it records a key of
/// `key`'s type; None when no host is left on it.
fn without_host(line: &str, field: &str, key: &PublicKey) -> Option<String> {
    let mut parts = line.split_whitespace();
    let (Some(hosts), Some(algo)) = (parts.next(), parts.next()) else {
        return Some(line.to_string());
    };
    if hosts.starts_with('#') || hosts.starts_with('@') {
        return Some(line.to_string());
    }
    let same_type = match algo.parse::<russh::keys::Algorithm>() {
        Ok(a) => a == key.algorithm() || (a.is_rsa() && key.algorithm().is_rsa()),
        Err(_) => false,
    };
    if !same_type || !hosts.split(',').any(|h| h.eq_ignore_ascii_case(field)) {
        return Some(line.to_string());
    }
    let others: Vec<&str> = hosts
        .split(',')
        .filter(|h| !h.eq_ignore_ascii_case(field))
        .collect();
    if others.is_empty() {
        return None;
    }
    let rest = line.trim_start()[hosts.len()..].trim_start();
    Some(format!("{} {rest}", others.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const ED_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
    const EC: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBLwNSlPpl6oYaG82J8X4YQmadq9xmnfVwqqZRjGRSCP2bCau+Gan0ilgHxqiGsv9ABSvb24J6ssuvhDfdZV6VAM=";

    fn key(s: &str) -> PublicKey {
        PublicKey::from_openssh(s).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cargo-sftp-kh-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("known_hosts")
    }

    #[test]
    fn host_field_brackets_other_ports() {
        assert_eq!(host_field("Example.COM", 22), "example.com");
        assert_eq!(host_field("example.com", 2222), "[example.com]:2222");
    }

    #[test]
    fn verdicts() {
        let recorded = vec![key(ED_A)];
        assert_eq!(verdict(&key(ED_A), &recorded), Verdict::Known);
        assert_eq!(verdict(&key(ED_B), &recorded), Verdict::Changed);
        assert_eq!(verdict(&key(EC), &recorded), Verdict::Unknown);
        assert_eq!(verdict(&key(EC), &[]), Verdict::Unknown);
    }

    #[test]
    fn reads_hashed_and_plain_entries() {
        let path = scratch("read");
        std::fs::write(
            &path,
            format!(
                "# comment\n|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= {ED_B}\n\
                 other.org,[localhost]:2222 {ED_A}\n"
            ),
        )
        .unwrap();
        let files = vec![path.clone()];
        let hashed = recorded_keys("example.com", 22, &files);
        assert_eq!(hashed.len(), 1);
        assert_eq!(verdict(&key(ED_B), &hashed), Verdict::Known);
        let plain = recorded_keys("LOCALHOST", 2222, &files);
        assert_eq!(verdict(&key(ED_A), &plain), Verdict::Known);
        assert!(recorded_keys("localhost", 22, &files).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn remember_replaces_only_the_same_host_and_type() {
        let path = scratch("write");
        std::fs::write(
            &path,
            format!("[h]:2222 {ED_A}\nh {ED_A}\n[h]:2222 {EC}\nother,[h]:2222 {ED_A}\n"),
        )
        .unwrap();
        remember(&path, "h", 2222, &key(ED_B)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            vec![
                format!("h {ED_A}").as_str(),
                format!("[h]:2222 {EC}").as_str(),
                format!("other {ED_A}").as_str(),
                format!("[h]:2222 {ED_B}").as_str(),
            ]
        );
        let files = vec![path.clone()];
        let keys = recorded_keys("h", 2222, &files);
        assert_eq!(verdict(&key(ED_B), &keys), Verdict::Known);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn remember_creates_the_file() {
        let path = scratch("create");
        std::fs::remove_file(&path).ok();
        remember(&path, "h", 22, &key(EC)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("h {EC}\n"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
