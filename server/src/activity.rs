//! Append-only activity log (`/data/activity.jsonl`, DESIGN 8.6): one JSON object per line,
//! `{at, kind, device, group, title, rev, detail}`. Rotated at 1 MiB, one old file kept.

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

pub const MAX_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Event {
    /// unix seconds
    pub at: i64,
    /// upload, jksv_upload, nx2apple_upload, web_upload, rollback, delete_rev, delete_game, copy,
    /// pin, note, pair, device_revoke, member_move, group_create, group_rename, group_delete,
    /// lease_clear, nx2apple_config, refused
    pub kind: String,
    pub device: String,
    /// group id ("" when not about a group)
    pub group: String,
    /// title id ("" when not about a game)
    pub title: String,
    pub rev: Option<u64>,
    pub detail: String,
}

pub struct Activity {
    path: PathBuf,
    max: u64,
    lock: Mutex<()>,
}

impl Activity {
    pub fn new(root: &std::path::Path) -> Activity {
        Activity::with_max(root, MAX_BYTES)
    }

    /// Rotation threshold override (tests).
    pub fn with_max(root: &std::path::Path, max: u64) -> Activity {
        Activity { path: root.join("activity.jsonl"), max, lock: Mutex::new(()) }
    }

    /// Same format in another file (e.g. the server-wide `audit.jsonl`).
    pub fn named(root: &std::path::Path, file: &str) -> Activity {
        Activity { path: root.join(file), max: MAX_BYTES, lock: Mutex::new(()) }
    }

    fn old(&self) -> PathBuf {
        self.path.with_extension("jsonl.1")
    }

    /// Never fails the caller: a log problem must not break a save.
    pub fn log(&self, ev: &Event) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut line) = serde_json::to_vec(ev) else { return };
        line.push(b'\n');
        if fs::metadata(&self.path).map(|m| m.len() >= self.max).unwrap_or(false) {
            let _ = fs::rename(&self.path, self.old());
        }
        let r = OpenOptions::new().create(true).append(true).open(&self.path).and_then(|mut f| f.write_all(&line));
        if let Err(e) = r {
            tracing::warn!("activity log: {e}");
        }
    }

    /// The newest `limit` events, newest first.
    pub fn recent(&self, limit: usize) -> Vec<Event> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Event> = vec![];
        for p in [self.path.clone(), self.old()] {
            let Ok(s) = fs::read_to_string(&p) else { continue };
            for l in s.lines().rev() {
                if let Ok(e) = serde_json::from_str::<Event>(l) {
                    out.push(e);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        out
    }
}
