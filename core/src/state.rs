//! `work/state.json`: per (uid, title) sync state, uid -> profile map, global pause.

use crate::host;
use crate::util::{Error, Result};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use serde::{Deserialize, Serialize};

pub const ST_SYNCED: &str = "synced";
pub const ST_PENDING: &str = "pending_upload";
pub const ST_UPDATE: &str = "update_available";
pub const ST_CONFLICT: &str = "conflict";
pub const ST_LOCKED: &str = "locked";
pub const ST_ERROR: &str = "error";
pub const ST_BLOCKED: &str = "blocked";

fn ask() -> String {
    "ask".to_string()
}
fn synced() -> String {
    ST_SYNCED.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveState {
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub base_rev: u64,
    #[serde(default)]
    pub base_content: String,
    /// Content hash of the local save at the last sync.
    #[serde(default)]
    pub local_content: String,
    #[serde(default = "synced")]
    pub status: String,
    #[serde(default)]
    pub remote_rev: u64,
    #[serde(default)]
    pub remote_content: String,
    #[serde(default)]
    pub remote_device: String,
    #[serde(default)]
    pub remote_saved_at: i64,
    #[serde(default)]
    pub last_sync: i64,
    #[serde(default)]
    pub error: String,
    #[serde(default = "ask")]
    pub policy_down: String,
    #[serde(default = "ask")]
    pub policy_up: String,
    #[serde(default)]
    pub title_name: String,
    #[serde(default)]
    pub nickname: String,
    /// Content hash last computed while no game was using the save (the scan cache).
    #[serde(default)]
    pub scan_content: String,
    #[serde(default)]
    pub scan_commit_id: u64,
    #[serde(default)]
    pub scan_at: i64,
}

impl Default for SaveState {
    fn default() -> Self {
        SaveState {
            profile: String::new(),
            base_rev: 0,
            base_content: String::new(),
            local_content: String::new(),
            status: synced(),
            remote_rev: 0,
            remote_content: String::new(),
            remote_device: String::new(),
            remote_saved_at: 0,
            last_sync: 0,
            error: String::new(),
            policy_down: ask(),
            policy_up: ask(),
            title_name: String::new(),
            nickname: String::new(),
            scan_content: String::new(),
            scan_commit_id: 0,
            scan_at: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileRef {
    pub profile: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// key = "<uid>/<title>"
    #[serde(default)]
    pub saves: BTreeMap<String, SaveState>,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileRef>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub nicknames: BTreeMap<String, String>,
}

pub fn key(uid: &str, title: &str) -> String {
    format!("{uid}/{title}")
}

pub fn split_key(k: &str) -> (&str, &str) {
    k.split_once('/').unwrap_or((k, ""))
}

impl SaveState {
    /// Forgets the sync base (the save moved to another group); policies, names and the
    /// scan cache are kept.
    pub fn reset_base(&mut self) {
        self.profile = String::new();
        self.base_rev = 0;
        self.base_content = String::new();
        self.local_content = String::new();
        self.status = synced();
        self.remote_rev = 0;
        self.remote_content = String::new();
        self.remote_device = String::new();
        self.remote_saved_at = 0;
        self.last_sync = 0;
        self.error = String::new();
    }
}

impl State {
    /// A uid is now mapped to `profile` (group): every save of that uid whose base belongs to
    /// another non-empty group loses its base (DESIGN 8.1), so the first-sync rules apply.
    pub fn rebase_uid(&mut self, uid: &str, profile: &str) -> bool {
        let mut any = false;
        let prefix = format!("{uid}/");
        for (k, st) in self.saves.iter_mut() {
            if k.starts_with(&prefix) && !st.profile.is_empty() && st.profile != profile {
                st.reset_base();
                any = true;
            }
        }
        any
    }

    pub fn load(path: &str) -> State {
        match host::read_string(path) {
            Ok(s) => match serde_json::from_str::<State>(&s) {
                Ok(st) => st,
                Err(_) => {
                    // never lose a corrupt file silently
                    let _ = host::rename(path, &format!("{path}.bad"));
                    State::default()
                }
            },
            Err(_) => State::default(),
        }
    }

    pub fn save(&self, path: &str) -> Result<()> {
        let s = serde_json::to_string_pretty(self).map_err(|e| Error::Bad(e.to_string()))?;
        host::write_file_atomic(path, s.as_bytes())?;
        Ok(())
    }
}
