//! Connections for transfers, kept open between jobs for a while so a run
//! of small transfers does not sign in each time.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::console::Console;
use crate::i18n::i18n_f;
use crate::remote::{Backend, Result};
use crate::sites::Site;

/// How long an unused connection is kept.
const IDLE: Duration = Duration::from_secs(90);

type Idle = HashMap<String, Vec<(Box<dyn Backend>, Instant)>>;

fn idle() -> &'static Mutex<Idle> {
    static P: OnceLock<Mutex<Idle>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What makes two connections interchangeable: an edited site gets fresh ones.
fn key(site: &Site) -> String {
    format!(
        "{}|{:?}|{}|{}|{}|{:?}|{}",
        site.id, site.protocol, site.host, site.port, site.user, site.auth, site.key_path
    )
}

/// A connection to `site`: an idle one, or a new one.
pub async fn take(site: &Site) -> Result<Box<dyn Backend>> {
    let stale = {
        let mut map = idle().lock().unwrap_or_else(|e| e.into_inner());
        let mut stale = Vec::new();
        for list in map.values_mut() {
            let (old, keep): (Vec<_>, Vec<_>) =
                list.drain(..).partition(|(_, t)| t.elapsed() > IDLE);
            *list = keep;
            stale.extend(old.into_iter().map(|(b, _)| b));
        }
        let found = map.get_mut(&key(site)).and_then(|l| l.pop()).map(|(b, _)| b);
        (stale, found)
    };
    let (stale, found) = stale;
    drop_all(stale);
    // An idle connection the server has since closed is found out here,
    // with one cheap command, not halfway into the job.
    if let Some(mut b) = found {
        if b.keepalive().await.is_ok() {
            return Ok(b);
        }
        b.disconnect().await;
    }
    connect(site).await
}

/// A new connection for a transfer, with its own line in the console.
pub async fn connect(site: &Site) -> Result<Box<dyn Backend>> {
    let console = Console::new(i18n_f("{site}, transfers", &[("site", &site.display_name())]));
    let mut spec = site.spec(crate::session::load_secret(site).await);
    crate::session::connect_with_password(site, &mut spec, &console, &crate::runtime::UiPrompter::shared())
        .await
}

/// Hand a working connection back for the next job.
pub fn give_back(site: &Site, b: Box<dyn Backend>) {
    let mut map = idle().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key(site)).or_default().push((b, Instant::now()));
}

/// Close every idle connection to a site (it was edited or removed).
pub fn forget(site_id: &str) {
    let stale: Vec<Box<dyn Backend>> = {
        let mut map = idle().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<String> = map
            .keys()
            .filter(|k| k.split('|').next() == Some(site_id))
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|k| map.remove(&k))
            .flatten()
            .map(|(b, _)| b)
            .collect()
    };
    drop_all(stale);
}

fn drop_all(list: Vec<Box<dyn Backend>>) {
    for mut b in list {
        crate::runtime::spawn(async move { b.disconnect().await });
    }
}
