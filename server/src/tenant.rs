//! One account's data (DESIGN 9.1): everything sections 1-8 describe, rooted at
//! `/data/users/<id>/`.

use crate::accounts::Clock;
use crate::config::Config;
use crate::store::Store;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub struct Tenant {
    /// account id
    pub id: String,
    /// server config with `data` = this tenant's folder
    pub cfg: Config,
    pub store: Arc<Store>,
    pub dav: dav_server::DavHandler,
    pub nx2apple: Arc<crate::nx2apple::Nx2Apple>,
    pub nx_dav: dav_server::DavHandler,
    pub pairing: crate::pairing::Pairing,
    pub play: crate::playtime::Playtime,
    quota: AtomicU64,
    max_devices: AtomicU32,
    usage: Mutex<Option<(i64, u64)>>,
}

/// Legacy top-level entries that belong to a tenant (moved by the migration).
pub const TENANT_ENTRIES: &[&str] = &[
    "profiles.json",
    "titles.json",
    "pending.json",
    "saves",
    "devices.json",
    "revoked.json",
    "activity.jsonl",
    "activity.jsonl.1",
    "nx2apple.json",
    "nx2apple-cache",
    "trash",
    "tmp",
];

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            n += dir_size(&e.path());
        } else {
            n += md.len();
        }
    }
    n
}

impl Tenant {
    pub fn open(base: &Config, id: &str, dir: PathBuf, clock: Clock) -> Result<Tenant, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut cfg = base.clone();
        cfg.data = dir.clone();
        let store = Arc::new(Store::with_clock(&dir, cfg.keep, cfg.max_bytes, clock).map_err(|e| format!("{e:?}"))?);
        let dav = dav_server::DavHandler::builder()
            .filesystem(Box::new(crate::dav::JksvFs::new(store.clone())))
            .strip_prefix("/dav")
            .methods(dav_server::DavMethodSet::WEBDAV_RO)
            .build_handler();
        let nx2apple = Arc::new(crate::nx2apple::Nx2Apple::new(store.clone()));
        let nx_dav = dav_server::DavHandler::builder()
            .filesystem(Box::new(crate::nx2apple::NxFs::new(nx2apple.clone())))
            .locksystem(dav_server::fakels::FakeLs::new())
            .strip_prefix("/nx2apple")
            .methods(dav_server::DavMethodSet::WEBDAV_RO)
            .build_handler();
        let pairing = crate::pairing::Pairing::new(&dir, id);
        let play = crate::playtime::Playtime::open(&dir);
        Ok(Tenant {
            id: id.to_string(),
            cfg,
            store,
            dav,
            nx2apple,
            nx_dav,
            pairing,
            play,
            quota: AtomicU64::new(0),
            max_devices: AtomicU32::new(0),
            usage: Mutex::new(None),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.cfg.data
    }

    pub fn set_limits(&self, quota_bytes: u64, max_devices: u32) {
        self.quota.store(quota_bytes, Ordering::Relaxed);
        self.max_devices.store(max_devices, Ordering::Relaxed);
    }

    /// 0 = unlimited
    pub fn quota(&self) -> u64 {
        self.quota.load(Ordering::Relaxed)
    }

    pub fn max_devices(&self) -> u32 {
        self.max_devices.load(Ordering::Relaxed)
    }

    /// Bytes used by saves and trash (cached 60 s).
    pub fn usage(&self) -> u64 {
        let now = self.store.now();
        let mut g = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, n)) = *g {
            if now - at < 60 {
                return n;
            }
        }
        let n = dir_size(&self.cfg.data.join("saves")) + dir_size(&self.cfg.data.join("trash"));
        *g = Some((now, n));
        n
    }

    pub fn usage_changed(&self) {
        *self.usage.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Would `incoming` more bytes exceed the quota?
    pub fn over_quota(&self, incoming: u64) -> bool {
        let q = self.quota();
        q > 0 && self.usage().saturating_add(incoming) > q
    }

    /// Housekeeping (startup, then hourly).
    pub fn maintenance(&self) {
        let n = self.store.purge_trash();
        if n > 0 {
            tracing::info!("{}: trash: purged {n} folder(s) older than {} days", self.id, crate::store::TRASH_DAYS);
        }
        self.nx2apple.maintenance();
    }
}
