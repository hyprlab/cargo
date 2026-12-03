//! Passwords, passphrases and secret keys, kept in the desktop's keyring
//! (the Secret Service), one entry per site. They never touch the config
//! files.

const SERVICE: &str = "co.hyprlab.Cargo";

fn entry(site_id: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, site_id)
        .map_err(|e| tracing::warn!("keyring entry for {site_id}: {e}"))
        .ok()
}

/// The secret saved for a site. Blocking: call it from the runtime.
pub fn load(site_id: &str) -> Option<String> {
    match entry(site_id)?.get_password() {
        Ok(p) => Some(p),
        Err(keyring::Error::NoEntry) => None,
        Err(e) => {
            tracing::warn!("keyring read for {site_id}: {e}");
            None
        }
    }
}

/// Save a site's secret; an empty one removes it, so a cleared field never
/// leaves an empty password behind.
pub fn store(site_id: &str, secret: &str) {
    let Some(e) = entry(site_id) else { return };
    let result = if secret.is_empty() {
        match e.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            other => other,
        }
    } else {
        e.set_password(secret)
    };
    if let Err(err) = result {
        tracing::warn!("keyring write for {site_id}: {err}");
    }
}

pub fn remove(site_id: &str) {
    store(site_id, "");
}

/// Secrets typed into Quick Connect: kept in memory for the session only,
/// never written to the keyring.
fn transient_store() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

pub fn set_transient(site_id: &str, secret: &str) {
    if let Ok(mut m) = transient_store().lock() {
        m.insert(site_id.to_string(), secret.to_string());
    }
}

pub fn transient(site_id: &str) -> Option<String> {
    transient_store().lock().ok()?.get(site_id).cloned()
}
