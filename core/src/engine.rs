//! The sync engine: ties config, state, HTTP, zips and decisions together.

use crate::cmd::{self, Command};
use crate::config::{self, Config};
use crate::decision::{self, Action, Decision, Facts, Head};
use crate::hash;
use crate::host;
use crate::http::{Body, Client, Sink};
use crate::meta::{self, SaveMeta};
use crate::state::*;
use crate::util::*;
use crate::zip::{self, ZipReader};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde_json::{json, Value};

pub const VERSION: &str = "0.1.0";
const KEEP_BACKUPS: usize = 5;

/// Identifies one local save: who, which game, where it is mounted.
#[derive(Debug, Clone, Default)]
pub struct SaveRef {
    pub uid: String,
    pub title: String,
    pub title_name: String,
    pub nickname: String,
    pub root: String,
    pub rev: Option<u64>,
}

impl SaveRef {
    pub fn parse(json: &str) -> Result<SaveRef> {
        let v: Value = serde_json::from_str(json).map_err(|e| Error::Bad(format!("bad save json: {e}")))?;
        let s = SaveRef {
            uid: jstr(&v, "uid"),
            title: jstr(&v, "title").to_ascii_lowercase(),
            title_name: jstr(&v, "title_name"),
            nickname: jstr(&v, "nickname"),
            root: jstr(&v, "root"),
            rev: v.get("rev").and_then(|r| r.as_u64()),
        };
        if !valid_slug(&s.uid) {
            return bad("bad uid");
        }
        if !valid_title(&s.title) {
            return bad("bad title id");
        }
        Ok(s)
    }
    fn need_root(&self) -> Result<&str> {
        if self.root.is_empty() {
            return bad("save root missing");
        }
        Ok(&self.root)
    }
    fn key(&self) -> String {
        key(&self.uid, &self.title)
    }
}

pub struct Core {
    pub work: String,
    pub cfg: Config,
    client: Option<Client>,
    pub state: State,
    pub heads: Vec<Head>,
    pub online: bool,
    pub last_error: String,
    pub last_refresh: i64,
    updated_ms: i64,
    config_path: String,
    device_default: String,
    auth_error: bool,
    pair: Value,
    test: Value,
    pub play: crate::play::PlayState,
}

fn now() -> i64 {
    host::unix_time()
}

fn err_json(e: &Error) -> Value {
    json!({"ok": false, "result": if matches!(e, Error::Net(_)) { "offline" } else { "error" }, "error": e.to_string()})
}

impl Core {
    pub fn open(work_dir: &str, config_path: &str) -> Result<Core> {
        let work = work_dir.trim_end_matches('/').to_string();
        for d in ["", "cache", "backups", "tmp", "cmd"] {
            host::mkdir_p(&host::join(&work, d))?;
        }
        host::set_log_file(&host::join(&work, "log.txt"));
        let cfg = host::read_string(config_path).map(|s| config::parse(&s)).unwrap_or_default();
        let state = State::load(&host::join(&work, "state.json"));
        let _ = host::clear_dir(&host::join(&work, "tmp"));
        host::info(&format!("savesync-core {VERSION} opened, server={} device={}", cfg.server, cfg.device));
        let idle = json!({"state": "idle", "error": "", "at": 0});
        let mut c = Core {
            work,
            cfg,
            client: None,
            state,
            heads: Vec::new(),
            online: false,
            last_error: String::new(),
            last_refresh: 0,
            updated_ms: 0,
            config_path: config_path.to_string(),
            device_default: String::new(),
            auth_error: false,
            pair: idle.clone(),
            test: json!({"state": "idle", "error": "", "at": 0, "latency_ms": 0}),
            play: Default::default(),
        };
        c.rebuild_client();
        c.play_open();
        c.write_status();
        Ok(c)
    }

    pub fn configured(&self) -> bool {
        !self.cfg.server.is_empty() && !self.cfg.token.is_empty()
    }

    /// Configured device name, else the console's default name, else `switch`.
    pub fn device(&self) -> String {
        if !self.cfg.device.is_empty() {
            self.cfg.device.clone()
        } else if !self.device_default.is_empty() {
            self.device_default.clone()
        } else {
            "switch".to_string()
        }
    }

    fn rebuild_client(&mut self) {
        self.client = if self.configured() { Client::new(&self.cfg.server, &self.cfg.token, &self.device()).ok() } else { None };
    }

    /// Write config.ini atomically and apply it in-process.
    fn apply_config(&mut self) -> Result<()> {
        host::write_file_atomic(&self.config_path, config::render(&self.cfg).as_bytes())?;
        self.rebuild_client();
        self.online = false;
        Ok(())
    }

    /// Unix ms, strictly increasing across writes so readers can detect fresh files despite FAT's 2 s mtime.
    fn stamp(&mut self) -> i64 {
        self.updated_ms = (now() * 1000).max(self.updated_ms + 1);
        self.updated_ms
    }

    fn p(&self, name: &str) -> String {
        host::join(&self.work, name)
    }

    pub(crate) fn client(&self) -> Result<&Client> {
        self.client.as_ref().ok_or_else(|| Error::Bad("not configured".into()))
    }

    fn save_state(&self) {
        if let Err(e) = self.state.save(&self.p("state.json")) {
            host::warn(&format!("cannot write state.json: {e}"));
        }
    }

    /// Track connectivity from a result.
    pub(crate) fn note<T>(&mut self, r: &Result<T>) {
        match r {
            Ok(_) => {
                self.online = true;
                self.auth_error = false;
            }
            Err(Error::Http { status: 401, .. }) => {
                self.auth_error = true;
            }
            Err(Error::Net(m)) => {
                self.online = false;
                self.last_error = m.clone();
            }
            Err(_) => {}
        }
    }

    // ---- server access ----------------------------------------------------------------

    pub fn ping(&mut self) -> Result<()> {
        let r = self.client().and_then(|c| c.get_json("/api/v2/ping").map(|_| ()));
        self.note(&r);
        r
    }

    pub fn register(&mut self, users_json: &str) -> Value {
        let users: Value = match serde_json::from_str(users_json) {
            Ok(v) => v,
            Err(e) => return err_json(&Error::Bad(format!("bad users json: {e}"))),
        };
        // remember nicknames even while unconfigured (needed after pairing)
        if let Some(a) = users.as_array() {
            for u in a {
                let (uid, n) = (jstr(u, "uid"), jstr(u, "nickname"));
                if valid_slug(&uid) && !n.is_empty() {
                    self.state.nicknames.insert(uid, n);
                }
            }
            self.save_state();
        }
        if !self.configured() {
            return json!({"ok": false, "result": "unconfigured", "error": "not configured"});
        }
        match self.register_users(&users) {
            Ok(()) => json!({"ok": true, "profiles": self.state.profiles.len()}),
            Err(e) => err_json(&e),
        }
    }

    fn register_users(&mut self, users: &Value) -> Result<()> {
        let list: Vec<Value> = users
            .as_array()
            .map(|a| a.iter().map(|u| json!({"uid": jstr(u, "uid"), "nickname": jstr(u, "nickname")})).collect())
            .unwrap_or_default();
        for u in &list {
            if !valid_slug(&jstr(u, "uid")) {
                return bad("bad uid in users");
            }
        }
        let body = json!({"device": self.device(), "users": list});
        let r = self.client().and_then(|c| {
            let resp = c.send_json("POST", "/api/v2/devices/register", &body)?;
            if !resp.ok() {
                return Err(resp.into_error());
            }
            resp.json()
        });
        self.note(&r);
        let v = r?;
        let map = v.get("map").and_then(|m| m.as_array()).cloned().unwrap_or_default();
        for m in map {
            let (uid, profile) = (jstr(&m, "uid"), jstr(&m, "profile"));
            if uid.is_empty() || profile.is_empty() {
                continue;
            }
            self.state.rebase_uid(&uid, &profile);
            self.state.profiles.insert(uid, ProfileRef { profile, name: jstr(&m, "name") });
        }
        for u in &list {
            let n = jstr(u, "nickname");
            if !n.is_empty() {
                self.state.nicknames.insert(jstr(u, "uid"), n);
            }
        }
        self.save_state();
        Ok(())
    }

    fn profile_of(&mut self, sr: &SaveRef) -> Result<String> {
        if let Some(p) = self.state.profiles.get(&sr.uid) {
            let p = p.profile.clone();
            self.state.rebase_uid(&sr.uid, &p);
            return Ok(p);
        }
        let nick = if sr.nickname.is_empty() { self.state.nicknames.get(&sr.uid).cloned().unwrap_or_default() } else { sr.nickname.clone() };
        self.register_users(&json!([{"uid": sr.uid, "nickname": nick}]))?;
        self.state.profiles.get(&sr.uid).map(|p| p.profile.clone()).ok_or_else(|| Error::Bad("server did not map this user".into()))
    }

    fn parse_heads(v: &Value) -> Vec<Head> {
        let arr = match v {
            Value::Array(a) => a.clone(),
            Value::Object(_) => v.get("saves").or_else(|| v.get("heads")).and_then(|x| x.as_array()).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        arr.iter().map(Head::from_json).filter(|h| !h.title.is_empty()).collect()
    }

    fn fetch_heads(&mut self, profile: Option<&str>) -> Result<Vec<Head>> {
        let path = match profile {
            Some(p) => format!("/api/v2/saves?profile={}", url_escape(p)),
            None => "/api/v2/saves".to_string(),
        };
        let r = self.client().and_then(|c| c.get_json(&path));
        self.note(&r);
        Ok(Self::parse_heads(&r?))
    }

    fn merge_heads(&mut self, scope: Option<&str>, fresh: Vec<Head>) {
        self.heads.retain(|h| scope.map(|p| h.profile != p).unwrap_or(false));
        self.heads.extend(fresh);
    }

    fn fetch_head(&mut self, profile: &str, title: &str) -> Result<Option<Head>> {
        let fresh = self.fetch_heads(Some(profile))?;
        let head = fresh.iter().find(|h| h.title == title).cloned();
        self.merge_heads(Some(profile), fresh);
        Ok(head)
    }

    fn cached_head(&self, profile: &str, title: &str) -> Option<&Head> {
        self.heads.iter().find(|h| h.profile == profile && h.title == title)
    }

    pub fn refresh(&mut self) -> Value {
        self.try_pair_code();
        if !self.configured() {
            return json!({"ok": false, "result": "unconfigured", "error": "not configured"});
        }
        let r = self.ping().and_then(|_| self.fetch_heads(None));
        match r {
            Ok(h) => {
                let n = h.len();
                self.merge_heads(None, h);
                self.last_refresh = now();
                self.last_error.clear();
                self.update_remote_info();
                self.save_state();
                let play = self.play_sync();
                self.write_status();
                json!({"ok": true, "online": true, "heads": n, "play": play})
            }
            Err(e) => {
                self.write_status();
                err_json(&e)
            }
        }
    }

    /// Copy what we know about the cloud head into the per-save states.
    fn update_remote_info(&mut self) {
        let keys: Vec<String> = self.state.saves.keys().cloned().collect();
        for k in keys {
            let (uid, title) = split_key(&k);
            let Some(pr) = self.state.profiles.get(uid) else { continue };
            let Some(h) = self.heads.iter().find(|h| h.profile == pr.profile && h.title == title) else { continue };
            let st = self.state.saves.get_mut(&k).unwrap();
            st.remote_rev = h.rev;
            st.remote_content = h.content.clone();
            st.remote_device = h.device.clone();
            st.remote_saved_at = h.saved_at;
            if st.title_name.is_empty() {
                st.title_name = h.title_name.clone();
            }
        }
    }

    // ---- decisions ---------------------------------------------------------------------

    fn entry(&mut self, sr: &SaveRef, profile: &str) -> &mut SaveState {
        let st = self.state.saves.entry(sr.key()).or_default();
        st.profile = profile.to_string();
        if !sr.nickname.is_empty() {
            st.nickname = sr.nickname.clone();
        }
        if !sr.title_name.is_empty() {
            st.title_name = sr.title_name.clone();
        }
        st
    }

    fn store_scan(&mut self, sr: &SaveRef, content: &str, commit_id: Option<u64>) {
        let st = self.state.saves.entry(sr.key()).or_default();
        st.scan_content = content.to_string();
        st.scan_at = now();
        if let Some(c) = commit_id {
            st.scan_commit_id = c;
        }
    }

    /// Hash a mounted save (no game running) and cache the result.
    pub fn scan(&mut self, save_json: &str, commit_id: u64) -> Value {
        let sr = match SaveRef::parse(save_json) {
            Ok(s) => s,
            Err(e) => return err_json(&e),
        };
        let root = match sr.need_root() {
            Ok(r) => r.to_string(),
            Err(e) => return err_json(&e),
        };
        let h = match hash::hash_dir(&root) {
            Ok(h) => h,
            Err(e) => return err_json(&e),
        };
        self.store_scan(&sr, &h, Some(commit_id));
        let empty = hash::empty_content();
        let st = self.state.saves.get(&sr.key());
        let changed = decision::local_changed(&h, st, &empty);
        let status = st.map(|s| s.status.clone()).unwrap_or_else(|| "new".to_string());
        self.save_state();
        self.write_status();
        json!({"ok": true, "content": h, "changed_since_last_sync": changed, "status": status})
    }

    pub fn needs_scan(&self, uid: &str, title: &str, commit_id: u64) -> bool {
        match self.state.saves.get(&key(uid, title)) {
            Some(s) => s.scan_at == 0 || s.scan_content.is_empty() || s.scan_commit_id != commit_id,
            None => true,
        }
    }

    fn none_json(&self, sr: &SaveRef, action: &str, reason: &str, error: &str) -> Value {
        json!({"action": action, "auto": false, "reason": reason, "error": error, "uid": sr.uid, "title": sr.title,
               "title_name": sr.title_name, "prompt": null, "remote": null})
    }

    fn decide(&mut self, sr: &SaveRef, launch: bool) -> Value {
        if !self.configured() {
            return self.none_json(sr, "none", "not configured", "");
        }
        if self.state.paused {
            return self.none_json(sr, "none", "paused", "");
        }
        if !self.cfg.enabled {
            return self.none_json(sr, "none", "disabled", "");
        }
        let root = sr.root.clone();
        if root.is_empty() && self.state.saves.get(&sr.key()).map(|s| s.scan_content.is_empty()).unwrap_or(true) {
            return self.none_json(sr, "none", "not scanned", "");
        }
        let profile = match self.profile_of(sr) {
            Ok(p) => p,
            Err(Error::Net(m)) => return self.none_json(sr, "offline", "server unreachable", &m),
            Err(e) => return self.none_json(sr, "error", "register failed", &e.to_string()),
        };
        let local = if root.is_empty() {
            self.state.saves.get(&sr.key()).map(|s| s.scan_content.clone()).unwrap_or_default()
        } else {
            match hash::hash_dir(&root) {
                Ok(h) => {
                    self.store_scan(sr, &h, None);
                    h
                }
                Err(e) => return self.none_json(sr, "error", "cannot read local save", &e.to_string()),
            }
        };
        let head = match self.fetch_head(&profile, &sr.title) {
            Ok(h) => h,
            Err(Error::Net(m)) => {
                self.write_status();
                return self.none_json(sr, "offline", "server unreachable", &m);
            }
            Err(e) => return self.none_json(sr, "error", "cannot read cloud head", &e.to_string()),
        };
        let title_name = if !sr.title_name.is_empty() {
            sr.title_name.clone()
        } else {
            self.state.saves.get(&sr.key()).map(|s| s.title_name.clone()).filter(|s| !s.is_empty()).or_else(|| head.as_ref().map(|h| h.title_name.clone())).unwrap_or_default()
        };
        let empty = hash::empty_content();
        let t = now();
        let dev = self.device();
        let d: Decision = {
            let facts = Facts {
                now: t,
                enabled: self.cfg.enabled,
                device: &dev,
                title_name: &title_name,
                local: &local,
                empty: &empty,
                state: self.state.saves.get(&sr.key()),
                remote: head.as_ref(),
            };
            if launch {
                decision::decide_launch(&facts)
            } else {
                decision::decide_exit(&facts)
            }
        };
        // record
        let mut sr2 = sr.clone();
        sr2.title_name = title_name.clone();
        self.record(&sr2, &profile, head.as_ref(), &d, &local, t);
        // leases: take it while playing, drop it when the game has exited
        if !launch {
            let _ = self.lease(&profile, &sr.title, false);
        } else if d.action == Action::None && !d.remote_changed {
            let _ = self.lease(&profile, &sr.title, true);
        }
        self.save_state();
        self.write_status();
        let mut v = d.to_json(head.as_ref());
        v["uid"] = json!(sr.uid);
        v["title"] = json!(sr.title);
        v["title_name"] = json!(title_name);
        v["error"] = json!("");
        v
    }

    fn record(&mut self, sr: &SaveRef, profile: &str, head: Option<&Head>, d: &Decision, local: &str, t: i64) {
        let st = self.entry(sr, profile);
        if let Some(h) = head {
            st.remote_rev = h.rev;
            st.remote_content = h.content.clone();
            st.remote_device = h.device.clone();
            st.remote_saved_at = h.saved_at;
        }
        if d.adopt {
            if let Some(h) = head {
                st.base_rev = h.rev;
                st.base_content = h.content.clone();
                st.local_content = local.to_string();
                st.status = ST_SYNCED.to_string();
                st.last_sync = t;
                st.error.clear();
            }
            return;
        }
        if st.status == ST_BLOCKED {
            return;
        }
        st.status = match d.action {
            Action::Update => ST_UPDATE,
            Action::Conflict => ST_CONFLICT,
            Action::Upload => ST_PENDING,
            Action::Locked => ST_LOCKED,
            Action::Blocked => ST_BLOCKED,
            Action::None => {
                if d.local_changed && d.remote_changed {
                    ST_CONFLICT
                } else if d.local_changed {
                    ST_PENDING
                } else if d.remote_changed {
                    ST_UPDATE
                } else {
                    ST_SYNCED
                }
            }
        }
        .to_string();
        if d.action == Action::None && !d.local_changed && !d.remote_changed && head.is_none() && local == hash::empty_content() {
            // nothing anywhere: remember an empty baseline
            st.local_content = local.to_string();
        }
    }

    pub fn check_launch(&mut self, save_json: &str) -> Value {
        match SaveRef::parse(save_json) {
            Ok(sr) => self.decide(&sr, true),
            Err(e) => json!({"action": "error", "error": e.to_string(), "prompt": null}),
        }
    }

    pub fn check_exit(&mut self, save_json: &str) -> Value {
        match SaveRef::parse(save_json) {
            Ok(sr) => self.decide(&sr, false),
            Err(e) => json!({"action": "error", "error": e.to_string(), "prompt": null}),
        }
    }

    // ---- leases ------------------------------------------------------------------------

    /// Ok(true) = we hold it / released, Ok(false) = held by another device (423).
    pub fn lease(&mut self, profile: &str, title: &str, acquire: bool) -> Result<bool> {
        let path = format!("/api/v2/saves/{}/{}/lease", url_escape(profile), title);
        let r = self.client().and_then(|c| c.request(if acquire { "POST" } else { "DELETE" }, &path, &[], Body::None, Sink::Mem));
        let resp = match r {
            Ok(x) => x,
            Err(e) => {
                self.note::<()>(&Err(e.clone()));
                return Err(e);
            }
        };
        match resp.status {
            423 => Ok(false),
            s if (200..300).contains(&s) || s == 404 => Ok(true),
            _ => {
                let e = resp.into_error();
                self.note::<()>(&Err(e.clone()));
                Err(e)
            }
        }
    }

    // ---- download / apply --------------------------------------------------------------

    fn cache_path(&self, profile: &str, title: &str, rev: u64) -> String {
        self.p(&format!("cache/{profile}_{title}_r{rev}.zip"))
    }

    /// Get a verified zip (cache or download). Returns (path, content hash, zip meta bytes).
    fn fetch_zip(&mut self, profile: &str, title: &str, head: &Head, rev: Option<u64>) -> Result<(String, String, Vec<u8>)> {
        let want_rev = rev.unwrap_or(head.rev);
        let is_head = want_rev == head.rev;
        let max = self.cfg.max_mb.max(1) * 1024 * 1024 * 2;
        let cache = self.cache_path(profile, title, want_rev);
        if is_head && host::exists(&cache) {
            if hash::sha256_file(&cache).map(|s| s == head.zip_sha).unwrap_or(false) {
                if let Ok(r) = verify_zip(&cache, title, &head.content, max) {
                    return Ok((cache, r.0, r.1));
                }
            }
            let _ = host::remove_file(&cache);
        }
        let tmp = self.p("tmp/download.zip");
        let mut path = format!("/api/v2/saves/{}/{}/data", url_escape(profile), title);
        if rev.is_some() {
            path.push_str(&format!("?rev={want_rev}"));
        }
        let resp = {
            let r = self.client().and_then(|c| c.request("GET", &path, &[], Body::None, Sink::File(&tmp)));
            self.note(&r);
            r?
        };
        if resp.status == 423 {
            let _ = host::remove_file(&tmp);
            return Err(Error::Http { status: 423, body: "locked".into() });
        }
        if !resp.ok() {
            let _ = host::remove_file(&tmp);
            return Err(resp.into_error());
        }
        let sha = hash::sha256_file(&tmp)?;
        let hdr_sha = resp.header("x-save-sha256").unwrap_or("").to_ascii_lowercase();
        if !hdr_sha.is_empty() && hdr_sha != sha {
            let _ = host::remove_file(&tmp);
            return bad("download corrupted (zip sha256 mismatch)");
        }
        if is_head && !head.zip_sha.is_empty() && head.zip_sha != sha {
            let _ = host::remove_file(&tmp);
            return bad("download does not match the announced head (changed meanwhile?)");
        }
        let expect = resp.header("x-save-content").unwrap_or(if is_head { head.content.as_str() } else { "" }).to_ascii_lowercase();
        let (content, m) = match verify_zip(&tmp, title, &expect, max) {
            Ok(x) => x,
            Err(e) => {
                let _ = host::remove_file(&tmp);
                return Err(e);
            }
        };
        let dest = if is_head { cache } else { self.p(&format!("cache/{profile}_{title}_r{want_rev}.zip")) };
        host::rename(&tmp, &dest)?;
        Ok((dest, content, m))
    }

    fn backup_dir(&self, sr: &SaveRef) -> String {
        self.p(&format!("backups/{}_{}", sr.uid, sr.title))
    }

    fn make_backup(&self, sr: &SaveRef, meta_bytes: &[u8]) -> Result<Option<String>> {
        let root = sr.need_root()?;
        if hash::walk_dir(root)?.is_empty() {
            return Ok(None);
        }
        let dir = self.backup_dir(sr);
        host::mkdir_p(&dir)?;
        let ts = format!("{:012}", now());
        let seq = host::list_dir(&dir)?
            .iter()
            .filter_map(|e| e.name.strip_prefix(ts.as_str())?.strip_prefix('_')?.strip_suffix(".zip")?.parse::<u32>().ok())
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let name = format!("{ts}_{seq:04}.zip");
        let path = host::join(&dir, &name);
        zip::write_zip_from_dir(root, meta_bytes, &path)?;
        let mut all: Vec<String> = host::list_dir(&dir)?.into_iter().filter(|e| e.name.ends_with(".zip")).map(|e| e.name).collect();
        all.sort();
        while all.len() > KEEP_BACKUPS {
            let old = all.remove(0);
            let _ = host::remove_file(&host::join(&dir, &old));
        }
        Ok(Some(path))
    }

    /// Replace the local save with the cloud head (or revision `sr.rev`).
    pub fn apply_update(&mut self, save_json: &str, commit: &mut dyn FnMut() -> bool) -> Value {
        let (sr, meta_override) = match SaveRef::parse(save_json) {
            Ok(s) => {
                let m = serde_json::from_str::<Value>(save_json).ok().and_then(|v| b64_decode(&jstr(&v, "meta_b64"))).filter(|m| m.len() == meta::META_LEN);
                (s, m)
            }
            Err(e) => return err_json(&e),
        };
        match self.apply_inner(&sr, meta_override, commit) {
            Ok(v) => v,
            Err(e) => {
                self.note::<()>(&Err(e.clone()));
                err_json(&e)
            }
        }
    }

    fn apply_inner(&mut self, sr: &SaveRef, meta_override: Option<Vec<u8>>, commit: &mut dyn FnMut() -> bool) -> Result<Value> {
        let root = sr.need_root()?.to_string();
        let profile = self.profile_of(sr)?;
        let Some(head) = self.fetch_head(&profile, &sr.title)? else { return bad("no cloud save for this game") };
        let (zip_path, content, zmeta) = match self.fetch_zip(&profile, &sr.title, &head, sr.rev) {
            Ok(x) => x,
            Err(Error::Http { status: 423, .. }) => {
                self.entry(sr, &profile).status = ST_LOCKED.to_string();
                self.save_state();
                self.write_status();
                return Ok(json!({"ok": false, "result": "locked", "error": "cloud save is in use on another device"}));
            }
            Err(e) => {
                self.entry(sr, &profile).error = e.to_string();
                self.save_state();
                return Err(e);
            }
        };
        let restoring_old = sr.rev.map(|r| r != head.rev).unwrap_or(false);
        let before = hash::hash_dir(&root).unwrap_or_default();
        let backup_meta = meta_override.unwrap_or_else(|| zmeta.clone());
        let backup = self.make_backup(sr, &backup_meta)?;
        let mut rd = ZipReader::open(&zip_path, self.cfg.max_mb.max(1) * 1024 * 1024 * 2)?;
        let write = (|| -> Result<()> {
            host::clear_dir(&root)?;
            if !commit() {
                return bad("commit failed");
            }
            rd.extract_to(&root, commit)?;
            let got = hash::hash_dir(&root)?;
            if got != content {
                return bad("verification failed: written save differs from the download");
            }
            Ok(())
        })();
        let t = now();
        match write {
            Ok(()) => {
                let st = self.entry(sr, &profile);
                st.base_rev = head.rev;
                st.base_content = head.content.clone();
                st.remote_rev = head.rev;
                st.remote_content = head.content.clone();
                st.remote_device = head.device.clone();
                st.remote_saved_at = head.saved_at;
                st.last_sync = t;
                st.error.clear();
                st.scan_content = content.clone();
                st.scan_at = t;
                if restoring_old {
                    // local now differs from the last sync on purpose: upload is pending
                    st.status = if content == st.local_content { ST_SYNCED } else { ST_PENDING }.to_string();
                } else {
                    st.local_content = content.clone();
                    st.status = ST_SYNCED.to_string();
                }
                if !restoring_old {
                    let _ = host::remove_file(&zip_path);
                }
                self.save_state();
                let _ = self.lease(&profile, &sr.title, true);
                self.write_status();
                Ok(json!({"ok": true, "result": "updated", "rev": head.rev, "restored_rev": sr.rev, "relaunch": self.cfg.relaunch, "backup": backup.is_some()}))
            }
            Err(werr) => {
                // restore the backup
                let restored = (|| -> Result<()> {
                    host::clear_dir(&root)?;
                    if let Some(b) = &backup {
                        let mut br = ZipReader::open(b, u64::MAX / 2)?;
                        br.extract_to(&root, commit)?;
                    } else if !commit() {
                        return bad("commit failed");
                    }
                    if hash::hash_dir(&root)? != before {
                        return bad("restore verification failed");
                    }
                    Ok(())
                })();
                let st = self.entry(sr, &profile);
                st.error = werr.to_string();
                let res = match restored {
                    Ok(()) => "restored",
                    Err(rerr) => {
                        st.status = ST_BLOCKED.to_string();
                        st.error = format!("{werr}; restore failed too: {rerr}");
                        "blocked"
                    }
                };
                let e = st.error.clone();
                self.save_state();
                self.write_status();
                Ok(json!({"ok": false, "result": res, "error": e, "backup": backup, "blocked": res == "blocked"}))
            }
        }
    }

    // ---- upload ------------------------------------------------------------------------

    pub fn upload(&mut self, save_json: &str, meta_b64: &str, force: bool) -> Value {
        let sr = match SaveRef::parse(save_json) {
            Ok(s) => s,
            Err(e) => return err_json(&e),
        };
        let meta_bytes = if meta_b64.is_empty() { None } else { b64_decode(meta_b64) };
        match self.upload_inner(&sr, meta_bytes, force) {
            Ok(v) => v,
            Err(e) => {
                self.note::<()>(&Err(e.clone()));
                err_json(&e)
            }
        }
    }

    fn upload_inner(&mut self, sr: &SaveRef, meta_bytes: Option<Vec<u8>>, force: bool) -> Result<Value> {
        let root = sr.need_root()?.to_string();
        if self.state.saves.get(&sr.key()).map(|s| s.status == ST_BLOCKED).unwrap_or(false) {
            return Ok(json!({"ok": false, "result": "blocked", "error": "save is blocked until a successful download"}));
        }
        let profile = self.profile_of(sr)?;
        let m = match meta_bytes {
            Some(m) if !m.is_empty() => m,
            _ => meta::default_meta(&sr.title, &sr.uid)?,
        };
        let decoded = SaveMeta::decode(&m)?;
        if decoded.title_hex() != sr.title {
            return bad("meta applicationID does not match the title");
        }
        let tmp = self.p("tmp/upload.zip");
        let info = zip::write_zip_from_dir(&root, &m, &tmp)?;
        if info.size > self.cfg.max_mb.max(1) * 1024 * 1024 {
            let _ = host::remove_file(&tmp);
            return bad("save is larger than the server limit");
        }
        let base = self.state.saves.get(&sr.key()).map(|s| s.base_rev).unwrap_or(0);
        let t = now();
        let mut headers: Vec<(&str, String)> = alloc::vec![
            ("Content-Type", "application/zip".to_string()),
            ("X-Save-Sha256", info.zip_sha.clone()),
            ("X-Save-Content", info.content.clone()),
            ("X-Save-Base-Rev", base.to_string()),
            ("X-Saved-At", t.to_string()),
        ];
        if force {
            headers.push(("X-Save-Force", "1".to_string()));
        }
        let tn = if sr.title_name.is_empty() { self.state.saves.get(&sr.key()).map(|s| s.title_name.clone()).unwrap_or_default() } else { sr.title_name.clone() };
        if !tn.is_empty() {
            headers.push(("X-Title-Name", url_escape(&tn)));
        }
        let path = format!("/api/v2/saves/{}/{}/data", url_escape(&profile), sr.title);
        let r = self.client().and_then(|c| c.request("PUT", &path, &headers, Body::File(&tmp), Sink::Mem));
        let _ = host::remove_file(&tmp);
        self.note(&r);
        let resp = r?;
        let body = resp.json().unwrap_or(Value::Null);
        match resp.status {
            200 | 201 => {
                let rev = ju64(&body, "rev");
                let unchanged = body.get("unchanged").and_then(|b| b.as_bool()).unwrap_or(false);
                let dev = self.device();
                let st = self.entry(sr, &profile);
                st.base_rev = rev;
                st.base_content = info.content.clone();
                st.local_content = info.content.clone();
                st.remote_rev = rev;
                st.remote_content = info.content.clone();
                st.remote_device = dev;
                st.remote_saved_at = t;
                st.status = ST_SYNCED.to_string();
                st.last_sync = t;
                st.error.clear();
                st.scan_content = info.content.clone();
                st.scan_at = t;
                self.save_state();
                // keep the cached head in step with what we just uploaded (else status shows update_available)
                let nh = decision::Head {
                    profile: profile.clone(), profile_name: String::new(), title: sr.title.clone(), title_name: tn.clone(), rev,
                    content: info.content.clone(), zip_sha: info.zip_sha.clone(), size: info.size, saved_at: t, device: self.device(),
                    revisions: 0, lease: None,
                };
                match self.heads.iter_mut().find(|h| h.profile == profile && h.title == sr.title) {
                    Some(h) => {
                        let (pn, rv) = (h.profile_name.clone(), h.revisions);
                        *h = decision::Head { profile_name: pn, revisions: if unchanged { rv } else { rv + 1 }, ..nh };
                    }
                    None => self.heads.push(nh),
                }
                let _ = self.lease(&profile, &sr.title, false);
                self.write_status();
                Ok(json!({"ok": true, "result": if unchanged { "unchanged" } else { "uploaded" }, "rev": rev, "content": info.content}))
            }
            409 => {
                let st = self.entry(sr, &profile);
                st.status = ST_CONFLICT.to_string();
                st.remote_rev = ju64(&body, "rev");
                st.remote_device = jstr(&body, "device");
                st.remote_saved_at = body.get("saved_at").map(time_from_json).unwrap_or(0);
                st.remote_content = jstr(&body, "content");
                self.save_state();
                self.write_status();
                Ok(json!({"ok": false, "result": "conflict", "error": "cloud save changed meanwhile", "remote": body}))
            }
            423 => {
                self.entry(sr, &profile).status = ST_LOCKED.to_string();
                self.save_state();
                self.write_status();
                Ok(json!({"ok": false, "result": "locked", "error": "cloud save is in use on another device"}))
            }
            _ => {
                let e = resp.into_error();
                self.entry(sr, &profile).error = e.to_string();
                self.save_state();
                Err(e)
            }
        }
    }

    // ---- prefetch ----------------------------------------------------------------------

    pub fn prefetch(&mut self) -> Value {
        if !self.configured() {
            return json!({"ok": true, "fetched": 0, "reason": "not configured"});
        }
        if self.state.paused || !self.cfg.enabled {
            return json!({"ok": true, "fetched": 0, "reason": "paused"});
        }
        let mut fetched = 0;
        let mut errors = 0;
        let mut keep: Vec<String> = Vec::new();
        let keys: Vec<String> = self.state.saves.keys().cloned().collect();
        for k in keys {
            let (uid, title) = split_key(&k);
            let (uid, title) = (uid.to_string(), title.to_string());
            let Some(profile) = self.state.profiles.get(&uid).map(|p| p.profile.clone()) else { continue };
            let Some(head) = self.cached_head(&profile, &title).cloned() else { continue };
            let st = self.state.saves.get(&k).cloned();
            if !decision::remote_changed(Some(&head), st.as_ref()) && st.as_ref().map(|s| s.status != ST_BLOCKED).unwrap_or(true) {
                continue;
            }
            keep.push(format!("{profile}_{title}_r{}.zip", head.rev));
            if head.locked_for(&self.device(), now()) {
                continue;
            }
            let cache = self.cache_path(&profile, &title, head.rev);
            if host::exists(&cache) && hash::sha256_file(&cache).map(|s| s == head.zip_sha).unwrap_or(false) {
                continue;
            }
            match self.fetch_zip(&profile, &title, &head, None) {
                Ok(_) => fetched += 1,
                Err(e) => {
                    errors += 1;
                    host::warn(&format!("prefetch {title}: {e}"));
                    if matches!(e, Error::Net(_)) {
                        break;
                    }
                }
            }
        }
        // drop cache files nobody needs any more
        if let Ok(list) = host::list_dir(&self.p("cache")) {
            for e in list {
                if !keep.contains(&e.name) {
                    let _ = host::remove_file(&self.p(&format!("cache/{}", e.name)));
                }
            }
        }
        self.write_status();
        json!({"ok": errors == 0, "fetched": fetched, "errors": errors})
    }

    // ---- policy / commands -------------------------------------------------------------

    pub fn set_policy(&mut self, uid: &str, title: &str, down: &str, up: &str) -> bool {
        let ok = |p: &str| matches!(p, "ask" | "always" | "never");
        if !valid_slug(uid) || !valid_title(title) || !ok(down) || !ok(up) {
            return false;
        }
        let st = self.state.saves.entry(key(uid, title)).or_default();
        st.policy_down = down.to_string();
        st.policy_up = up.to_string();
        if let Some(p) = self.state.profiles.get(uid) {
            st.profile = p.profile.clone();
        }
        self.save_state();
        self.write_status();
        true
    }

    fn profile_for(&self, uid: &str) -> Result<String> {
        self.state.profiles.get(uid).map(|p| p.profile.clone()).ok_or_else(|| Error::Bad("unknown user (register first)".into()))
    }

    pub fn command(&mut self, line: &str) -> Value {
        let c = match cmd::parse(line) {
            Ok(c) => c,
            Err(e) => return err_json(&e),
        };
        match self.run_command(c) {
            Ok(v) => v,
            Err(e) => {
                self.note::<()>(&Err(e.clone()));
                err_json(&e)
            }
        }
    }

    fn run_command(&mut self, c: Command) -> Result<Value> {
        match c {
            Command::Sync => {
                let r = self.refresh();
                if r["ok"] != true {
                    return Ok(r);
                }
                let p = self.prefetch();
                Ok(json!({"ok": true, "result": "synced", "refresh": r, "prefetch": p}))
            }
            Command::Pause | Command::Resume => {
                self.state.paused = matches!(c, Command::Pause);
                self.save_state();
                self.write_status();
                Ok(json!({"ok": true, "result": if self.state.paused { "paused" } else { "resumed" }}))
            }
            Command::Policy { uid, title, down, up } => {
                let ok = self.set_policy(&uid, &title, &down, &up);
                Ok(json!({"ok": ok, "result": "policy"}))
            }
            Command::History { uid, title } => {
                let profile = self.profile_for(&uid)?;
                let v = self.history(&profile, &title)?;
                let out = json!({"updated": self.stamp(), "uid": uid, "title": title, "profile": profile, "history": v});
                host::write_file_atomic(&self.p("history.json"), out.to_string().as_bytes())?;
                Ok(json!({"ok": true, "result": "history", "history": out["history"]}))
            }
            Command::Restore { uid, title, rev } => Ok(json!({"ok": true, "result": "apply",
                "followup": {"op": "apply_update", "uid": uid, "title": title, "rev": rev}})),
            Command::UseServer { uid, title } | Command::Download { uid, title } => Ok(json!({"ok": true, "result": "apply",
                "followup": {"op": "apply_update", "uid": uid, "title": title}})),
            Command::Upload { uid, title, force } => Ok(json!({"ok": true, "result": "upload",
                "followup": {"op": "upload", "uid": uid, "title": title, "force": force}})),
            Command::Rollback { uid, title, rev } => {
                let profile = self.profile_for(&uid)?;
                let path = format!("/api/v2/saves/{}/{}/rollback?rev={rev}", url_escape(&profile), title);
                let r = self.client().and_then(|c| c.request("POST", &path, &[], Body::None, Sink::Mem));
                self.note(&r);
                let resp = r?;
                if !resp.ok() {
                    return Err(resp.into_error());
                }
                Ok(json!({"ok": true, "result": "apply", "server": resp.json().unwrap_or(Value::Null),
                    "followup": {"op": "apply_update", "uid": uid, "title": title}}))
            }
            Command::KeepLocal { uid, title } => {
                let profile = self.profile_for(&uid)?;
                let Some(head) = self.fetch_head(&profile, &title)? else {
                    return Ok(json!({"ok": true, "result": "kept"}));
                };
                let k = key(&uid, &title);
                let st = self.state.saves.entry(k).or_default();
                st.profile = profile;
                let was_never = decision::never_synced(Some(st));
                st.base_rev = head.rev;
                st.base_content = head.content.clone();
                st.remote_rev = head.rev;
                st.remote_content = head.content.clone();
                st.remote_device = head.device.clone();
                st.remote_saved_at = head.saved_at;
                if was_never {
                    // never synced: whatever is local now differs from the baseline by definition
                    st.last_sync = now();
                    st.local_content = hash::empty_content();
                }
                if st.status == ST_BLOCKED {
                    return Ok(json!({"ok": false, "result": "blocked", "error": "blocked saves cannot be kept; use the cloud save"}));
                }
                st.status = ST_PENDING.to_string();
                self.save_state();
                self.write_status();
                Ok(json!({"ok": true, "result": "kept", "rev": head.rev}))
            }
            Command::Pair { server, code } => Ok(self.pair_cmd(&server, &code)),
            Command::Config { key, value } => Ok(self.config_cmd(&key, &value)),
            Command::DeviceDefault(n) => {
                if config::valid_device(&n) {
                    self.device_default = n;
                    if self.cfg.device.is_empty() {
                        self.rebuild_client();
                    }
                }
                self.write_status();
                Ok(json!({"ok": true, "result": "device_default"}))
            }
            Command::Test => Ok(self.test_cmd()),
            Command::PlayBegin { uid, title, start } => self.play_begin(&uid, &title, start),
            Command::PlayUid(uid) => self.play_uid(&uid),
            Command::PlayTick { secs, now } => self.play_tick(secs, now),
            Command::PlayEnd { now } => {
                let r = self.play_end(now);
                self.write_status();
                r
            }
            Command::PlaySync => Ok(self.play_sync()),
            Command::Unpair => {
                self.cfg.token.clear();
                self.apply_config()?;
                self.auth_error = false;
                self.pair = json!({"state": "idle", "error": "", "at": 0});
                self.write_status();
                Ok(json!({"ok": true, "result": "unpaired"}))
            }
            Command::Lease { uid, title, acquire } => {
                let profile = self.profile_for(&uid)?;
                let held = self.lease(&profile, &title, acquire)?;
                Ok(json!({"ok": held, "result": if held { "leased" } else { "locked" }}))
            }
        }
    }

    /// `pair_code=` in config.ini (written by hand or downloaded from the web UI): pair once.
    /// A wrong/expired code is dropped; a network error keeps it for the next idle pass.
    fn try_pair_code(&mut self) {
        if self.cfg.pair_code.is_empty() || self.cfg.server.is_empty() || !self.cfg.token.is_empty() {
            return;
        }
        let (server, code) = (self.cfg.server.clone(), self.cfg.pair_code.clone());
        let r = self.pair_cmd(&server, &code);
        let offline = self.pair["error"].as_str().is_some_and(|e| e.starts_with("无法连接"));
        if r["ok"] == true || !offline {
            self.cfg.pair_code.clear();
            if let Err(e) = self.apply_config() {
                host::warn(&format!("config.ini: {e}"));
            }
            host::info(&format!("pair_code from config.ini: {}", if r["ok"] == true { "paired" } else { "rejected" }));
        }
    }

    fn pair_cmd(&mut self, server: &str, code: &str) -> Value {
        let t = now();
        let fail = |c: &mut Core, msg: String| -> Value {
            c.pair = json!({"state": "error", "error": msg, "at": now()});
            c.write_status();
            json!({"ok": false, "result": "error", "error": c.pair["error"]})
        };
        if !code.bytes().all(|b| b.is_ascii_digit()) || code.is_empty() || code.len() > 12 {
            return fail(self, "配对码应为数字".to_string());
        }
        let server = server.trim_end_matches('/').to_string();
        let cl = match Client::new(&server, "", "") {
            Ok(c) => c,
            Err(e) => return fail(self, e.to_string()),
        };
        self.pair = json!({"state": "working", "error": "", "at": t});
        self.write_status();
        let body = json!({"code": code, "device": self.device()});
        let resp = match cl.send_json("POST", "/api/v2/pair", &body) {
            Ok(r) => r,
            Err(e) => return fail(self, format!("无法连接服务器: {e}")),
        };
        if !resp.ok() {
            let msg = match resp.status {
                403 => "配对码错误或已过期".to_string(),
                429 => "尝试次数过多，请稍后再试".to_string(),
                s => format!("服务器返回 {s}"),
            };
            return fail(self, msg);
        }
        let v = resp.json().unwrap_or(Value::Null);
        let token = jstr(&v, "token");
        if token.is_empty() {
            return fail(self, "服务器没有返回令牌".to_string());
        }
        self.cfg.server = server;
        self.cfg.token = token;
        let dev = jstr(&v, "device");
        if !dev.is_empty() {
            self.cfg.device = dev;
        }
        if let Err(e) = self.apply_config() {
            return fail(self, e.to_string());
        }
        self.auth_error = false;
        self.pair = json!({"state": "ok", "error": "", "at": now()});
        // register the users we already know, then refresh heads
        let users: Vec<Value> = self.state.nicknames.iter().map(|(u, n)| json!({"uid": u, "nickname": n})).collect();
        if !users.is_empty() {
            let r = self.register_users(&Value::Array(users));
            if let Err(e) = r {
                host::warn(&format!("register after pairing: {e}"));
            }
        }
        let r = self.refresh();
        json!({"ok": true, "result": "paired", "refresh": r})
    }

    fn config_cmd(&mut self, key: &str, value: &str) -> Value {
        let bad_v = |m: &str| json!({"ok": false, "result": "error", "error": m});
        let flag = |v: &str| match v {
            "1" | "true" | "on" => Some(true),
            "0" | "false" | "off" => Some(false),
            _ => None,
        };
        match key {
            "enabled" => match flag(value) {
                Some(b) => self.cfg.enabled = b,
                None => return bad_v("enabled must be 0 or 1"),
            },
            "relaunch" => match flag(value) {
                Some(b) => self.cfg.relaunch = b,
                None => return bad_v("relaunch must be 0 or 1"),
            },
            "idle_interval" => match value.parse::<u32>() {
                Ok(n) if (60..=86_400).contains(&n) => self.cfg.idle_interval = n,
                _ => return bad_v("idle_interval must be 60-86400"),
            },
            "device" => {
                if !config::valid_device(value) {
                    return bad_v("bad device name");
                }
                self.cfg.device = value.to_string();
            }
            "server" => {
                let v = value.trim_end_matches('/');
                if crate::http::parse_url(v).is_err() {
                    return bad_v("bad server url (http(s)://host:port)");
                }
                if v != self.cfg.server {
                    self.cfg.token.clear();
                    self.auth_error = false;
                }
                self.cfg.server = v.to_string();
            }
            _ => return bad_v("unknown config key"),
        }
        if let Err(e) = self.apply_config() {
            return err_json(&e);
        }
        self.write_status();
        json!({"ok": true, "result": "config"})
    }

    fn test_cmd(&mut self) -> Value {
        if !self.configured() {
            self.test = json!({"state": "error", "error": "未配置", "at": now(), "latency_ms": 0});
            self.write_status();
            return json!({"ok": false, "result": "unconfigured", "error": "not configured"});
        }
        let t0 = host::monotonic_ms();
        let r = self.ping();
        let ms = host::monotonic_ms().saturating_sub(t0);
        self.test = match &r {
            Ok(()) => json!({"state": "ok", "error": "", "at": now(), "latency_ms": ms}),
            Err(Error::Http { status: 401, .. }) => json!({"state": "error", "error": "令牌无效，需要重新配对", "at": now(), "latency_ms": ms}),
            Err(e) => json!({"state": "error", "error": e.to_string(), "at": now(), "latency_ms": ms}),
        };
        self.write_status();
        match r {
            Ok(()) => json!({"ok": true, "result": "test", "latency_ms": ms}),
            Err(e) => err_json(&e),
        }
    }

    pub fn history(&mut self, profile: &str, title: &str) -> Result<Value> {
        let path = format!("/api/v2/saves/{}/{}", url_escape(profile), title);
        let r = self.client().and_then(|c| c.get_json(&path));
        self.note(&r);
        let v = r?;
        Ok(v.get("history").cloned().unwrap_or(Value::Array(Vec::new())))
    }

    // ---- status ------------------------------------------------------------------------

    pub fn status(&mut self) -> Value {
        let mut v = self.build_status();
        v["updated"] = json!(self.stamp());
        let _ = host::write_file_atomic(&self.p("status.json"), v.to_string().as_bytes());
        v
    }

    pub(crate) fn write_status(&mut self) {
        let _ = self.status();
    }

    fn build_status(&self) -> Value {
        let t = now();
        let mut saves: Vec<Value> = Vec::new();
        for (k, st) in &self.state.saves {
            let (uid, title) = split_key(k);
            let head = self.state.profiles.get(uid).and_then(|p| self.cached_head(&p.profile, title));
            let mut status = st.status.clone();
            if status == ST_SYNCED && decision::remote_changed(head, Some(st)) && !decision::never_synced(Some(st)) {
                status = ST_UPDATE.to_string();
            }
            saves.push(json!({
                "uid": uid, "title": title, "title_name": st.title_name, "nickname": st.nickname, "profile": st.profile,
                "status": status, "base_rev": st.base_rev, "remote_rev": head.map(|h| h.rev).unwrap_or(st.remote_rev),
                "remote_device": head.map(|h| h.device.clone()).unwrap_or_else(|| st.remote_device.clone()),
                "remote_saved_at": head.map(|h| h.saved_at).unwrap_or(st.remote_saved_at),
                "last_sync": st.last_sync, "scan_at": st.scan_at, "error": st.error, "policy_down": st.policy_down, "policy_up": st.policy_up,
                "cached": head.map(|h| host::exists(&self.cache_path(&h.profile, &h.title, h.rev))).unwrap_or(false),
            }));
        }
        // cloud saves of our profiles that this console has not touched yet
        for h in &self.heads {
            let Some((uid, _)) = self.state.profiles.iter().find(|(_, p)| p.profile == h.profile) else { continue };
            if self.state.saves.contains_key(&key(uid, &h.title)) {
                continue;
            }
            saves.push(json!({
                "uid": uid, "title": h.title, "title_name": h.title_name, "nickname": "", "profile": h.profile,
                "status": "cloud_only", "base_rev": 0, "remote_rev": h.rev, "remote_device": h.device,
                "remote_saved_at": h.saved_at, "last_sync": 0, "scan_at": 0, "error": "", "policy_down": "ask", "policy_up": "ask", "cached": false,
            }));
        }
        json!({
            "version": VERSION, "time": t, "online": self.online, "paused": self.state.paused, "enabled": self.cfg.enabled,
            "server": self.cfg.server, "device": self.device(), "last_refresh": self.last_refresh,
            "last_error": self.last_error, "users": self.state.profiles.iter().map(|(u, p)| json!({"uid": u, "profile": p.profile, "name": p.name})).collect::<Vec<_>>(),
            "saves": saves,
            "configured": self.configured(),
            "config": {"server": self.cfg.server, "device": self.device(), "enabled": self.cfg.enabled,
                       "relaunch": self.cfg.relaunch, "idle_interval": self.cfg.idle_interval, "token_set": !self.cfg.token.is_empty(),
                       "pair_code_pending": !self.cfg.pair_code.is_empty() && !self.cfg.server.is_empty() && self.cfg.token.is_empty()},
            "pair": self.pair, "test": self.test, "auth_error": self.auth_error,
            "play": self.play_status(),
        })
    }
}

/// Full verification of a downloaded/cached zip: structure, CRCs, meta applicationID, content hash.
/// Returns (content hash, meta bytes).
pub fn verify_zip(path: &str, title: &str, expect_content: &str, max_total: u64) -> Result<(String, Vec<u8>)> {
    let mut z = ZipReader::open(path, max_total)?;
    let m = z.meta()?.ok_or_else(|| Error::Bad("zip has no .nx_save_meta.bin".into()))?;
    let dm = SaveMeta::decode(&m)?;
    if dm.title_hex() != title {
        return bad("zip belongs to a different game");
    }
    let content = z.content_hash()?;
    if !expect_content.is_empty() && content != expect_content {
        return bad("content hash mismatch");
    }
    Ok((content, m))
}
