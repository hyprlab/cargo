//! Looking for a newer Cargo, and installing it where the app can. How
//! depends on how it was installed: the Flatpak asks the Flatpak portal
//! (`flatpak`), the AppImage replaces itself (`appimage`), and the RPM and
//! DEB read the repository dnf and apt update them from (`packages`),
//! leaving the install to those. A build from source, or a distribution's
//! own package, has none of these, and the app never looks.
//!
//! The checks and the download run on the tokio runtime; the window's side
//! of it (when to look, the rail's indicator, the dialog) is `ui::updates`.

mod appimage;
pub mod flatpak;
mod packages;
mod version;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::Duration;

pub use appimage::Bundle;
pub use version::Version;

/// The package's name, which is also the binary's: the beta is a package
/// of its own, installed beside the stable one.
pub const PACKAGE: &str = if cfg!(feature = "beta") { "cargo-ftp-beta" } else { "cargo-ftp" };

/// Where the packages, the AppImage and the Flatpak come from.
const SITE: &str = "https://cargo.hyprlab.co";

/// How this copy of Cargo was installed, as far as updating it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    Flatpak,
    AppImage(PathBuf),
    Rpm,
    Deb,
}

impl Install {
    /// This copy's install, or None when it updates some other way.
    pub fn detect() -> Option<Self> {
        static DETECTED: OnceLock<Option<Install>> = OnceLock::new();
        DETECTED.get_or_init(Self::read).clone()
    }

    fn read() -> Option<Self> {
        // A debug build stands in for any install, to try each by hand.
        if cfg!(debug_assertions) {
            if let Ok(kind) = std::env::var("CARGO_FTP_UPDATES_AS") {
                return match kind.as_str() {
                    "flatpak" => Some(Self::Flatpak),
                    "rpm" => Some(Self::Rpm),
                    "deb" => Some(Self::Deb),
                    "appimage" => std::env::var_os("CARGO_FTP_UPDATES_BUNDLE").map(|p| Self::AppImage(PathBuf::from(p))),
                    _ => None,
                };
            }
        }
        if std::path::Path::new("/.flatpak-info").exists() {
            return Some(Self::Flatpak);
        }
        if let Some(bundle) = appimage_bundle() {
            return Some(Self::AppImage(bundle));
        }
        // The packages put the binary here and their repository beside it;
        // a distribution's package or `install.sh` does not do both.
        let packaged = std::env::current_exe().is_ok_and(|exe| exe == std::path::Path::new("/usr/bin").join(PACKAGE));
        if packaged && packages::is_rpm() {
            Some(Self::Rpm)
        } else if packaged && packages::is_deb() {
            Some(Self::Deb)
        } else {
            None
        }
    }

    /// The command that installs the update, for the packages.
    pub fn command(&self) -> Option<String> {
        match self {
            Self::Rpm => Some(format!("sudo dnf upgrade --refresh {PACKAGE}")),
            Self::Deb => Some(format!("sudo apt update && sudo apt install --only-upgrade {PACKAGE}")),
            _ => None,
        }
    }
}

/// The AppImage this runs from: the runtime names the bundle and its
/// mount, and the binary has to be inside that mount, so a variable left
/// over in the environment of something it started does not count.
pub fn appimage_bundle() -> Option<PathBuf> {
    let bundle = PathBuf::from(std::env::var_os("APPIMAGE")?);
    let mount = PathBuf::from(std::env::var_os("APPDIR")?);
    let exe = std::env::current_exe().ok()?;
    (bundle.is_file() && exe.starts_with(&mount)).then_some(bundle)
}

/// A newer Cargo that a check found (the Flatpak's come from the portal
/// as `flatpak::Event`s instead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its version, where the source says.
    pub version: Option<Version>,
    /// For an AppImage, the bundle to download.
    pub bundle: Option<Bundle>,
}

/// The version running now.
pub fn running() -> Version {
    // A debug build can pass for an older one, to be offered an update.
    if cfg!(debug_assertions) {
        if let Some(v) = std::env::var("CARGO_FTP_UPDATES_RUNNING").ok().and_then(|v| Version::parse(&v)) {
            return v;
        }
    }
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is SemVer")
}

/// Look for a newer Cargo than this one. Ok(None) when this is the newest.
pub async fn check(install: Install) -> Result<Option<Found>, String> {
    let newer = |v: Option<Version>| v.filter(|v| *v > running());
    match install {
        Install::Flatpak => Ok(None),
        Install::Rpm => Ok(newer(packages::newest_rpm().await?).map(|v| Found { version: Some(v), bundle: None })),
        Install::Deb => Ok(newer(packages::newest_deb().await?).map(|v| Found { version: Some(v), bundle: None })),
        Install::AppImage(path) => {
            let Some(bundle) = appimage::newer_bundle(&path).await? else {
                return Ok(None);
            };
            // The zsync file has no version; the apt suite of the same
            // channel, published with it, does. Only for the dialog's text:
            // a bundle that differs from this one is the update either way,
            // unless the suite says this version is already the newest.
            let version = appimage_version().await;
            if version.as_ref().is_some_and(|v| *v <= running()) {
                return Ok(None);
            }
            Ok(Some(Found { version, bundle: Some(bundle) }))
        }
    }
}

/// The newest version on this AppImage's channel, from its apt suite.
async fn appimage_version() -> Option<Version> {
    let suite = if cfg!(feature = "beta") { "beta" } else { "stable" };
    packages::deb_versions(&format!("{SITE}/deb"), suite, packages::deb_arch())
        .await
        .ok()?
        .into_iter()
        .max()
}

/// Download `bundle` and put it in place of the running AppImage.
/// `progress` gets the share done, 0 to 100, each time it moves.
pub async fn install_appimage(
    running: PathBuf,
    bundle: Bundle,
    cancel: std::sync::Arc<AtomicBool>,
    progress: impl FnMut(u32) + Send,
) -> Result<(), String> {
    appimage::install(&running, &bundle, &cancel, progress).await
}

/// Short timeouts for the checks: a slow server must not keep one alive.
fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("Cargo/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("the HTTP client builds")
    })
}

/// The download of a whole AppImage may take minutes; only a stall ends it.
fn download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("Cargo/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the HTTP client builds")
}

/// Up to `limit` bytes of `url`'s body: an index larger than that is not
/// one of ours, and a zsync header is read no further than it needs.
async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut resp = client()
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("{url}: {e}"))?;
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        body.extend_from_slice(&chunk);
        if body.len() >= limit {
            body.truncate(limit);
            break;
        }
    }
    Ok(body)
}
