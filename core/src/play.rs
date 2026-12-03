//! Play time on the console (DESIGN 9.5): the open session (checkpointed to `playing.json`),
//! the queue of closed sessions (`playtime.jsonl`), the console's own lifetime totals and the
//! NACP icons the shell drops into `icons/`.

use crate::engine::Core;
use crate::host;
use crate::http::{Body, Sink};
use crate::util::{is_hex, jstr, ji64, valid_title, Error, Result};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde_json::{json, Value};

/// Shorter sessions are not recorded.
pub const MIN_SECS: i64 = 10;
/// Checkpoint the open session at most this often.
pub const CHECKPOINT_SECS: i64 = 60;
pub const MAX_BATCH: usize = 500;
/// Icons uploaded per pass.
const ICONS_PER_PASS: usize = 20;
pub const ZERO_UID: &str = "00000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playing {
    pub uid: String,
    pub title: String,
    pub start: i64,
    pub secs: i64,
    /// wall clock of the last tick
    pub last: i64,
}

impl Playing {
    fn to_json(&self) -> Value {
        json!({"uid": self.uid, "title": self.title, "start": self.start, "secs": self.secs, "last": self.last})
    }
    fn from_json(v: &Value) -> Option<Playing> {
        let p = Playing { uid: jstr(v, "uid"), title: jstr(v, "title"), start: ji64(v, "start"), secs: ji64(v, "secs"), last: ji64(v, "last") };
        if valid_title(&p.title) && is_hex(&p.uid, 32) && p.start > 0 { Some(p) } else { None }
    }
    /// The closed session (end = last tick).
    fn session(&self) -> Value {
        let end = self.last.max(self.start);
        let secs = self.secs.min(end - self.start + 60).max(0);
        json!({"uid": self.uid, "title": self.title, "start": self.start, "end": end, "secs": secs})
    }
}

#[derive(Default)]
pub struct PlayState {
    pub playing: Option<Playing>,
    last_checkpoint: i64,
    pub totals_hash: String,
    pub icons_done: Vec<String>,
    pub queued: usize,
    pub last_upload: i64,
    pub last_error: String,
}

fn valid_uid(u: &str) -> bool {
    is_hex(u, 32)
}

/// FNV-1a over a string (change detection only).
fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

impl Core {
    fn play_path(&self, n: &str) -> String {
        host::join(&self.work, n)
    }

    /// At open: load play state and close a session left open by a crash or power loss.
    pub(crate) fn play_open(&mut self) {
        if let Ok(s) = host::read_string(&self.play_path("play_state.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&s) {
                self.play.totals_hash = jstr(&v, "totals_hash");
                self.play.icons_done = v.get("icons_done").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            }
        }
        if let Ok(s) = host::read_string(&self.play_path("playing.json")) {
            if let Some(p) = serde_json::from_str::<Value>(&s).ok().as_ref().and_then(Playing::from_json) {
                host::info(&format!("play: closing a session left open ({} {} s)", p.title, p.secs));
                self.queue_session(&p);
            }
            let _ = host::remove_file(&self.play_path("playing.json"));
        }
        self.play.queued = self.read_queue().len();
    }

    fn save_play_state(&self) {
        let v = json!({"totals_hash": self.play.totals_hash, "icons_done": self.play.icons_done});
        if let Err(e) = host::write_file_atomic(&self.play_path("play_state.json"), v.to_string().as_bytes()) {
            host::warn(&format!("play_state.json: {e}"));
        }
    }

    fn read_queue(&self) -> Vec<Value> {
        let Ok(s) = host::read_string(&self.play_path("playtime.jsonl")) else { return Vec::new() };
        s.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect()
    }

    fn write_queue(&mut self, q: &[Value]) {
        let path = self.play_path("playtime.jsonl");
        if q.is_empty() {
            let _ = host::remove_file(&path);
        } else {
            let mut s = String::new();
            for v in q {
                s.push_str(&v.to_string());
                s.push('\n');
            }
            if let Err(e) = host::write_file_atomic(&path, s.as_bytes()) {
                host::warn(&format!("playtime.jsonl: {e}"));
            }
        }
        self.play.queued = q.len();
    }

    fn queue_session(&mut self, p: &Playing) {
        if p.secs < MIN_SECS {
            return;
        }
        let mut q = self.read_queue();
        q.push(p.session());
        // keep the queue bounded (a console offline for months)
        let n = q.len();
        if n > 5000 {
            q.drain(..n - 5000);
        }
        self.write_queue(&q);
    }

    fn checkpoint(&mut self, force: bool) {
        let Some(p) = self.play.playing.clone() else { return };
        if !force && p.last - self.play.last_checkpoint < CHECKPOINT_SECS {
            return;
        }
        self.play.last_checkpoint = p.last;
        if let Err(e) = host::write_file_atomic(&self.play_path("playing.json"), p.to_json().to_string().as_bytes()) {
            host::warn(&format!("playing.json: {e}"));
        }
    }

    /// A game started (`uid` may be unknown: zeros, fixed later by `play_uid`).
    pub fn play_begin(&mut self, uid: &str, title: &str, start: i64) -> Result<Value> {
        if !valid_title(title) || !(uid.is_empty() || valid_uid(uid)) {
            return Err(Error::Bad("bad uid or title".into()));
        }
        if let Some(old) = self.play.playing.take() {
            self.queue_session(&old);
        }
        let start = if start > 0 { start } else { host::unix_time() };
        let uid = if uid.is_empty() { ZERO_UID.to_string() } else { uid.to_string() };
        self.play.playing = Some(Playing { uid, title: title.to_string(), start, secs: 0, last: start });
        self.checkpoint(true);
        Ok(json!({"ok": true}))
    }

    /// The launch user became known.
    pub fn play_uid(&mut self, uid: &str) -> Result<Value> {
        if !valid_uid(uid) {
            return Err(Error::Bad("bad uid".into()));
        }
        if let Some(p) = self.play.playing.as_mut() {
            p.uid = uid.to_string();
        }
        self.checkpoint(true);
        Ok(json!({"ok": true}))
    }

    /// `secs` more seconds of running (the shell excludes sleep); `now` = wall clock.
    pub fn play_tick(&mut self, secs: i64, now: i64) -> Result<Value> {
        let Some(p) = self.play.playing.as_mut() else { return Ok(json!({"ok": true, "playing": false})) };
        p.secs += secs.clamp(0, 3600);
        p.last = if now > 0 { now } else { host::unix_time() };
        self.checkpoint(false);
        Ok(json!({"ok": true, "playing": true}))
    }

    /// The game exited: queue the session and try to upload.
    pub fn play_end(&mut self, now: i64) -> Result<Value> {
        let Some(mut p) = self.play.playing.take() else { return Ok(json!({"ok": true, "queued": false})) };
        if now > 0 {
            p.last = now.max(p.start);
        }
        let recorded = p.secs >= MIN_SECS;
        self.queue_session(&p);
        let _ = host::remove_file(&self.play_path("playing.json"));
        let up = if self.configured() { self.play_flush() } else { json!({"ok": false}) };
        Ok(json!({"ok": true, "queued": recorded, "secs": p.secs, "upload": up}))
    }

    /// Upload queued sessions. 2xx and 4xx (other than 401/404/405/408/429) remove them from the queue.
    pub fn play_flush(&mut self) -> Value {
        let q = self.read_queue();
        if q.is_empty() || !self.configured() {
            return json!({"ok": true, "sent": 0});
        }
        let mut sent = 0;
        let mut rest: Vec<Value> = q;
        while !rest.is_empty() {
            let n = rest.len().min(MAX_BATCH);
            let batch: Vec<Value> = rest[..n].to_vec();
            let r = self.client().and_then(|c| c.send_json("POST", "/api/v2/playtime/sessions", &json!({"sessions": batch})));
            let r = match r {
                Ok(resp) if resp.ok() => Ok(resp),
                Ok(resp) => Err(resp.into_error()),
                Err(e) => Err(e),
            };
            self.note(&r);
            match r {
                Ok(_) => {
                    sent += n;
                    rest.drain(..n);
                }
                // 404/405: an older server without play time; keep the queue until it is updated
                Err(Error::Http { status, .. }) if !matches!(status, 401 | 404 | 405 | 408 | 429) && (400..500).contains(&status) => {
                    host::warn(&format!("play: server refused {n} session(s) ({status}); dropped"));
                    rest.drain(..n);
                }
                Err(e) => {
                    self.play.last_error = e.to_string();
                    self.write_queue(&rest);
                    return json!({"ok": false, "sent": sent, "error": e.to_string()});
                }
            }
        }
        self.write_queue(&rest);
        self.play.last_upload = host::unix_time();
        self.play.last_error.clear();
        json!({"ok": true, "sent": sent})
    }

    /// The console's lifetime totals: `[{uid, title, playtime_s, launches, first, last}]`.
    /// Uploaded only when they changed since the last successful upload.
    pub fn play_totals(&mut self, totals_json: &str) -> Value {
        let Ok(v) = serde_json::from_str::<Value>(totals_json) else { return json!({"ok": false, "error": "bad json"}) };
        let Some(arr) = v.as_array() else { return json!({"ok": false, "error": "array expected"}) };
        let list: Vec<Value> = arr.iter().filter(|t| valid_uid(&jstr(t, "uid")) && valid_title(&jstr(t, "title")) && ji64(t, "playtime_s") > 0).cloned().collect();
        let body = json!({"totals": list});
        let h = fnv(&body.to_string());
        if h == self.play.totals_hash {
            return json!({"ok": true, "sent": false, "unchanged": true});
        }
        let _ = host::write_file_atomic(&self.play_path("play_totals.json"), body.to_string().as_bytes());
        if !self.configured() {
            return json!({"ok": true, "sent": false});
        }
        self.send_totals()
    }

    fn send_totals(&mut self) -> Value {
        let Ok(s) = host::read_string(&self.play_path("play_totals.json")) else { return json!({"ok": true, "sent": false}) };
        let Ok(body) = serde_json::from_str::<Value>(&s) else { return json!({"ok": false}) };
        let r = self.client().and_then(|c| c.send_json("POST", "/api/v2/playtime/totals", &body));
        let r = match r {
            Ok(resp) if resp.ok() => Ok(()),
            Ok(resp) => Err(resp.into_error()),
            Err(e) => Err(e),
        };
        self.note(&r);
        match r {
            Ok(()) => {
                self.play.totals_hash = fnv(&body.to_string());
                self.save_play_state();
                let _ = host::remove_file(&self.play_path("play_totals.json"));
                json!({"ok": true, "sent": true})
            }
            Err(e) => json!({"ok": false, "sent": false, "error": e.to_string()}),
        }
    }

    /// Upload icons from `icons/<title>.jpg` that the server is missing.
    pub fn play_icons(&mut self) -> Value {
        let dir = self.play_path("icons");
        let Ok(entries) = host::list_dir(&dir) else { return json!({"ok": true, "uploaded": 0}) };
        let todo: Vec<String> = entries
            .iter()
            .filter_map(|e| e.name.strip_suffix(".jpg").map(|t| t.to_lowercase()))
            .filter(|t| valid_title(t) && !self.play.icons_done.contains(t))
            .take(200)
            .collect();
        if todo.is_empty() || !self.configured() {
            return json!({"ok": true, "uploaded": 0});
        }
        let r = self.client().and_then(|c| c.send_json("POST", "/api/v2/library/missing", &json!({"titles": todo})));
        let missing: Vec<String> = match r {
            Ok(resp) if resp.ok() => resp.json().ok().and_then(|v| v.get("icons").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default(),
            Ok(resp) => {
                let e = resp.into_error();
                if let Error::Http { status: 404, .. } = e {
                    // an older server: do not ask again for these
                    self.play.icons_done.extend(todo);
                    self.save_play_state();
                }
                return json!({"ok": false, "error": e.to_string()});
            }
            Err(e) => {
                let r: Result<()> = Err(e);
                self.note(&r);
                return json!({"ok": false});
            }
        };
        let mut uploaded = 0;
        for t in &todo {
            if !missing.contains(t) {
                self.play.icons_done.push(t.clone());
                continue;
            }
            if uploaded >= ICONS_PER_PASS {
                break;
            }
            let Ok(bytes) = host::read_file(&host::join(&dir, &format!("{t}.jpg"))) else { continue };
            let path = format!("/api/v2/titles/{t}/icon");
            let r = self.client().and_then(|c| c.request("PUT", &path, &[("Content-Type", "image/jpeg".to_string())], Body::Bytes(&bytes), Sink::Mem));
            match r {
                Ok(resp) if resp.ok() => {
                    uploaded += 1;
                    self.play.icons_done.push(t.clone());
                }
                Ok(resp) if (400..500).contains(&resp.status) && resp.status != 401 && resp.status != 429 => {
                    self.play.icons_done.push(t.clone());
                }
                _ => break,
            }
        }
        self.save_play_state();
        json!({"ok": true, "uploaded": uploaded})
    }

    /// Idle pass: sessions, pending totals, icons.
    pub fn play_sync(&mut self) -> Value {
        let s = self.play_flush();
        let t = if host::exists(&self.play_path("play_totals.json")) { self.send_totals() } else { json!({"ok": true, "sent": false}) };
        let i = self.play_icons();
        json!({"sessions": s, "totals": t, "icons": i})
    }

    pub fn play_status(&self) -> Value {
        json!({
            "playing": self.play.playing.as_ref().map(|p| json!({"title": p.title, "uid": p.uid, "start": p.start, "secs": p.secs})),
            "queued": self.play.queued, "last_upload": self.play.last_upload, "error": self.play.last_error,
        })
    }
}
