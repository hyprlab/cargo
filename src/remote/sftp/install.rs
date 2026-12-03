//! Putting the user's public key on an SSH server, as `ssh-copy-id` does:
//! sign in once with the password, and add the key to
//! `~/.ssh/authorized_keys` unless it is there already.
//!
//! The file is only ever appended to, never rewritten, so a connection
//! lost halfway cannot leave the server with a damaged authorized_keys.

use std::sync::Arc;

use super::SftpBackend;
use crate::i18n::{i18n, ni18n_f};
use crate::remote::{path, AuthMethod, Backend, ConnectSpec, Console, Error, ErrorKind, Progress, Prompter, Result};

/// The key's type and body: what identifies it, whatever options or
/// comment the line carries.
fn identity(line: &str) -> Option<(String, String)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let i = fields.iter().position(|f| {
        f.starts_with("ssh-") || f.starts_with("ecdsa-") || f.starts_with("sk-")
    })?;
    Some((fields[i].to_string(), fields.get(i + 1)?.to_string()))
}

/// The keys from `keys` an authorized_keys text does not hold yet.
pub fn missing(existing: &str, keys: &[String]) -> Vec<String> {
    let have: Vec<(String, String)> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(identity)
        .collect();
    let mut out: Vec<String> = Vec::new();
    for k in keys {
        if let Some(id) = identity(k) {
            if !have.contains(&id) && !out.iter().any(|o| identity(o) == Some(id.clone())) {
                out.push(k.trim().to_string());
            }
        }
    }
    out
}

/// Sign in with the password in `spec` and add `keys` to the account's
/// authorized_keys. Returns how many were added.
pub async fn install_keys(
    spec: &ConnectSpec,
    password: String,
    keys: &[String],
    console: Console,
    prompter: Arc<dyn Prompter>,
) -> Result<usize> {
    if keys.is_empty() {
        return Err(Error::new(ErrorKind::Local, i18n("There is no public key to install.")));
    }
    let mut with_password = spec.clone();
    with_password.auth = AuthMethod::Password;
    with_password.secret = Some(password);
    console.info(i18n("Signing in with the password to install the key"));
    let mut b = SftpBackend::connect(&with_password, console.clone(), prompter).await?;
    let result = install(&mut b, keys, &console).await;
    b.disconnect().await;
    result
}

async fn install(b: &mut SftpBackend, keys: &[String], console: &Console) -> Result<usize> {
    let home = b.home().await?;
    install_at(b, &path::join(&home, ".ssh"), keys, console).await
}

/// Add `keys` to `dir`/authorized_keys on any backend. Separate from the
/// sign-in so it can be tried against a scratch folder.
pub async fn install_at(b: &mut dyn Backend, dir: &str, keys: &[String], console: &Console) -> Result<usize> {
    match b.stat(&dir).await? {
        Some(e) if e.is_dir => {}
        Some(_) => {
            return Err(Error::protocol(i18n("~/.ssh on the server is not a folder.")));
        }
        None => {
            b.mkdir(&dir).await?;
            // sshd ignores keys in a folder others can write to.
            b.chmod(&dir, 0o700).await?;
        }
    }
    let file = path::join(&dir, "authorized_keys");
    let existing = b.stat(&file).await?;
    let mut text = Vec::new();
    if existing.is_some() {
        b.download(&file, 0, &mut text, &Progress::default()).await?;
    }
    let text = String::from_utf8_lossy(&text).into_owned();
    let new = missing(&text, keys);
    if new.is_empty() {
        console.info(i18n("The key is already in authorized_keys"));
        return Ok(0);
    }
    let mut add = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        add.push('\n');
    }
    for k in &new {
        add.push_str(k);
        add.push('\n');
    }
    let offset = text.len() as u64;
    let bytes = add.into_bytes();
    let mut input: &[u8] = &bytes;
    b.upload(&file, offset, &mut input, bytes.len() as u64, &Progress::default()).await?;
    if existing.is_none() {
        b.chmod(&file, 0o600).await?;
    }
    console.info(ni18n_f(
        "Added {n} key to ~/.ssh/authorized_keys",
        "Added {n} keys to ~/.ssh/authorized_keys",
        new.len() as u32,
        &[("n", &new.len().to_string())],
    ));
    Ok(new.len())
}

#[cfg(test)]
mod tests {
    use super::missing;

    #[test]
    fn adds_only_new_keys() {
        let existing = "# mine\nssh-ed25519 AAAA1 me@laptop\ncommand=\"x\" ssh-rsa BBBB2 other\n";
        let keys = vec![
            "ssh-ed25519 AAAA1 renamed-comment".to_string(),
            "ssh-ed25519 CCCC3 me@desk".to_string(),
            "ssh-rsa BBBB2".to_string(),
            "ssh-ed25519 CCCC3 again".to_string(),
        ];
        assert_eq!(missing(existing, &keys), vec!["ssh-ed25519 CCCC3 me@desk".to_string()]);
        assert_eq!(missing("", &keys[..1]), vec!["ssh-ed25519 AAAA1 renamed-comment".to_string()]);
    }
}
