//! Saved sites, in the order the rail shows them: ~/.config/cargo-ftp/sites.toml.

use serde::{Deserialize, Serialize};

use crate::remote::{AuthMethod, ConnectSpec, FtpMode, Protocol};

/// Colors offered for a new site, from the GNOME palette; each new site
/// takes the next one along.
pub const PALETTE: [&str; 10] = [
    "#3584e4", "#2190a4", "#3a944a", "#c88800", "#ed5b00", "#e62d42", "#d56199", "#9141ac",
    "#6f8396", "#986a44",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    /// Zero: the protocol's usual port.
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
    pub key_path: String,
    /// Where the server pane opens; empty for the server's own start.
    pub remote_path: String,
    /// Where the local pane goes on connecting; empty to stay put.
    pub local_path: String,
    pub color: String,
    /// Shown in the rail instead of the initials.
    pub emoji: String,
    /// A picture shown instead of the emoji or initials: the app's own
    /// square copy, in the config folder.
    pub picture: String,
    pub ftp_mode: FtpMode,
    /// WebDAV: the path the site lives under.
    pub base_path: String,
    /// S3: region and addressing.
    pub region: String,
    pub path_style: bool,
    pub verify_tls: bool,
    pub notes: String,
    /// Not saved: a Quick Connect session, shown in the rail while open.
    #[serde(skip)]
    pub transient: bool,
}

impl Default for Site {
    fn default() -> Self {
        Site {
            id: String::new(),
            name: String::new(),
            protocol: Protocol::Sftp,
            host: String::new(),
            port: 0,
            user: String::new(),
            auth: AuthMethod::Password,
            key_path: String::new(),
            remote_path: String::new(),
            local_path: String::new(),
            color: PALETTE[0].into(),
            emoji: String::new(),
            picture: String::new(),
            ftp_mode: FtpMode::Passive,
            base_path: String::new(),
            region: String::new(),
            path_style: false,
            verify_tls: true,
            notes: String::new(),
            transient: false,
        }
    }
}

impl Site {
    /// A fresh site with a new id and the next palette color.
    pub fn new(existing: &[Site]) -> Site {
        Site {
            id: new_id(),
            color: PALETTE[existing.len() % PALETTE.len()].into(),
            ..Site::default()
        }
    }

    /// The name shown in the rail: its own, else the server's.
    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            self.name.trim().to_string()
        } else if !self.host.is_empty() {
            self.host.clone()
        } else {
            crate::i18n::i18n("New Site")
        }
    }

    /// "user@host" (and the port when it is not the usual one).
    pub fn address(&self) -> String {
        let mut s = String::new();
        if !self.user.is_empty() && self.protocol != Protocol::S3 {
            s.push_str(&self.user);
            s.push('@');
        }
        s.push_str(&self.host);
        if self.port != 0 && self.port != self.protocol.default_port() {
            s.push_str(&format!(":{}", self.port));
        }
        s
    }

    /// Up to two letters for the rail's circle.
    pub fn initials(&self) -> String {
        // A site named by its server alone: "files.example.org" reads as
        // "FI", not the initials of its domain labels.
        let name = if self.name.trim().is_empty() {
            self.host.split('.').next().unwrap_or("").to_string()
        } else {
            self.display_name()
        };
        let words: Vec<&str> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let pick: String = match words.as_slice() {
            [] => "?".into(),
            [one] => one.chars().take(2).collect(),
            [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
        };
        pick.to_uppercase()
    }

    pub fn spec(&self, secret: Option<String>) -> ConnectSpec {
        let settings = crate::config::get();
        ConnectSpec {
            protocol: Some(self.protocol),
            host: self.host.trim().to_string(),
            port: self.port,
            user: self.user.trim().to_string(),
            auth: self.auth.clone(),
            secret,
            key_path: (!self.key_path.is_empty()).then(|| expand_home(&self.key_path)),
            ftp_mode: self.ftp_mode,
            base_path: self.base_path.clone(),
            region: self.region.clone(),
            path_style: self.path_style,
            timeout_secs: settings.timeout_secs,
            verify_tls: self.verify_tls,
        }
    }
}

/// "~/x" with the home folder spelled out.
pub fn expand_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => crate::paths::home().join(rest).to_string_lossy().into_owned(),
        None => p.to_string(),
    }
}

/// Move the item at `from` into the gap before `gap` (the length for the
/// end), as a drag between two others lands it. False when it stays put.
pub fn move_to_gap<T>(items: &mut Vec<T>, from: usize, gap: usize) -> bool {
    if from >= items.len() || gap > items.len() || gap == from || gap == from + 1 {
        return false;
    }
    let item = items.remove(from);
    items.insert(if gap > from { gap - 1 } else { gap }, item);
    true
}

pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}{:04x}", t.as_micros(), N.fetch_add(1, Ordering::Relaxed) & 0xffff)
}

#[derive(Default, Serialize, Deserialize)]
struct SitesFile {
    #[serde(default, rename = "site")]
    sites: Vec<Site>,
}

fn file() -> std::path::PathBuf {
    crate::paths::config_dir().join("sites.toml")
}

pub fn load() -> Vec<Site> {
    let path = file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    match toml::from_str::<SitesFile>(&text) {
        Ok(f) => f.sites,
        Err(e) => {
            let aside = path.with_extension("toml.unreadable");
            tracing::warn!("sites.toml does not parse ({e}); kept as {}", aside.display());
            let _ = std::fs::copy(&path, &aside);
            Vec::new()
        }
    }
}

pub fn save(sites: &[Site]) {
    let f = SitesFile {
        sites: sites.iter().filter(|s| !s.transient).cloned().collect(),
    };
    match toml::to_string_pretty(&f) {
        Ok(text) => {
            if let Err(e) = crate::paths::write_atomic(&file(), text.as_bytes()) {
                tracing::warn!("could not save sites: {e}");
            }
        }
        Err(e) => tracing::warn!("could not serialize sites: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_and_address() {
        let s = Site {
            name: "my web server".into(),
            host: "example.com".into(),
            user: "jo".into(),
            port: 2222,
            ..Site::default()
        };
        assert_eq!(s.initials(), "MW");
        assert_eq!(s.address(), "jo@example.com:2222");
        let t = Site { host: "files.example.org".into(), ..Site::default() };
        assert_eq!(t.initials(), "FI");
    }

    #[test]
    fn moves_to_a_gap() {
        let moved = |from, gap| {
            let mut v = vec!['a', 'b', 'c', 'd'];
            let changed = move_to_gap(&mut v, from, gap);
            (changed, v.into_iter().collect::<String>())
        };
        assert_eq!(moved(0, 2), (true, "bacd".into()));
        assert_eq!(moved(0, 4), (true, "bcda".into()));
        assert_eq!(moved(3, 0), (true, "dabc".into()));
        assert_eq!(moved(2, 1), (true, "acbd".into()));
        assert_eq!(moved(1, 1), (false, "abcd".into()));
        assert_eq!(moved(1, 2), (false, "abcd".into()));
        assert_eq!(moved(1, 5), (false, "abcd".into()));
    }

    #[test]
    fn round_trips() {
        let s = vec![Site { id: "a".into(), host: "h".into(), ..Site::default() }];
        let text = toml::to_string_pretty(&SitesFile { sites: s.clone() }).unwrap();
        let back: SitesFile = toml::from_str(&text).unwrap();
        assert_eq!(back.sites, s);
    }
}
