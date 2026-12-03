//! Storage: profiles, title names/aliases, saves (revisions of JKSV zips), leases.
//!
//! Layout under the data dir (DESIGN section 3):
//!   profiles.json, titles.json, pending.json, saves/<profile>/<title>/{meta.json,r<rev>.zip}, tmp/
//!
//! Readers never take locks (every file is replaced atomically); writers of one save serialise on
//! a per-save mutex. Lock order: save mutex, then registry mutex.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const LEASE_SECS: i64 = 600;
pub const TRASH_DAYS: i64 = 30;

#[derive(Debug)]
pub enum StoreError {
    NotFound(&'static str),
    Bad(String),
    Conflict(Revision),
    Locked(Lease),
    HeadRev,
    /// 409 with a message (e.g. group delete rules)
    Busy(String),
    Io(String),
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e.to_string())
    }
}
impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Io(e.to_string())
    }
}

type Res<T> = Result<T, StoreError>;

pub fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn valid_title(s: &str) -> bool {
    is_hex(s, 16)
}
pub fn valid_uid(s: &str) -> bool {
    is_hex(s, 32)
}
pub fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'_' || b == b'-')
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MapEntry {
    pub device: String,
    pub uid: String,
    pub profile: String,
    #[serde(default)]
    pub nickname: String,
}

/// A group deleted because its last member went away (or on request), with the trash paths of
/// its saves.
#[derive(Serialize, Clone, Debug)]
pub struct DroppedGroup {
    pub id: String,
    pub name: String,
    pub trash: Vec<String>,
}

#[derive(Debug)]
pub struct MemberRemoval {
    pub members: Vec<MapEntry>,
    pub groups: Vec<DroppedGroup>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct ProfilesFile {
    #[serde(default)]
    profiles: Vec<Profile>,
    #[serde(default)]
    map: Vec<MapEntry>,
    /// Unknown top-level keys (e.g. `nx2apple`) are preserved on every write.
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct TitleInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Default)]
struct Registry {
    pf: ProfilesFile,
    titles: BTreeMap<String, TitleInfo>,
    pending: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub rev: u64,
    pub zip_sha: String,
    pub content: String,
    pub size: u64,
    pub saved_at: i64,
    pub uploaded_at: i64,
    pub device: String,
    #[serde(default)]
    pub uid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Pinned revisions are exempt from retention (DESIGN 8.6).
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SaveIndex {
    pub profile: String,
    pub title: String,
    pub rev: u64,
    pub next_rev: u64,
    pub history: Vec<Revision>,
}

impl SaveIndex {
    pub fn head(&self) -> Option<&Revision> {
        self.history.iter().find(|r| r.rev == self.rev)
    }
    pub fn find(&self, rev: u64) -> Option<&Revision> {
        self.history.iter().find(|r| r.rev == rev)
    }
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub device: String,
    pub expires: i64,
}

#[derive(Serialize, Debug)]
pub struct HeadInfo {
    pub profile: String,
    pub profile_name: String,
    pub title: String,
    pub title_name: String,
    pub rev: u64,
    pub content: String,
    pub zip_sha: String,
    pub size: u64,
    pub saved_at: i64,
    pub uploaded_at: i64,
    pub device: String,
    pub revisions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<Lease>,
}

pub struct CommitReq {
    pub profile: String,
    pub title: String,
    pub zip_sha: String,
    pub content: String,
    pub size: u64,
    pub base_rev: u64,
    pub force: bool,
    pub device: String,
    pub uid: String,
    pub saved_at: Option<i64>,
    pub note: String,
    /// Replace the head instead of stacking on it when it came from this device recently.
    pub coalesce: Option<Coalesce>,
}

/// Coalescing rule (DESIGN 8.3): a head from `device` uploaded less than `window_secs` ago
/// (and not pinned) is replaced by the new revision.
#[derive(Clone, Debug)]
pub struct Coalesce {
    pub device: String,
    pub window_secs: i64,
}

#[derive(Debug)]
pub enum Commit {
    Unchanged(Revision),
    Stored(Revision),
    /// Stored, and the previous head (the `u64` revision) was dropped from the history.
    Replaced(Revision, u64),
}

impl Commit {
    pub fn rev(&self) -> &Revision {
        match self {
            Commit::Unchanged(r) | Commit::Stored(r) | Commit::Replaced(r, _) => r,
        }
    }
    pub fn unchanged(&self) -> bool {
        matches!(self, Commit::Unchanged(_))
    }
}

/// One revision as listed in a JKSV folder.
#[derive(Debug, Clone)]
pub struct DavEntry {
    pub name: String,
    pub profile: String,
    pub title: String,
    pub rev: Revision,
}

#[derive(Debug, Clone)]
pub struct DavFolder {
    /// the title this folder shows (None for a pending alias)
    pub title: Option<String>,
    pub mtime: i64,
}

pub struct Store {
    root: PathBuf,
    keep: usize,
    pub max_bytes: u64,
    reg: Mutex<Registry>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    leases: Mutex<HashMap<String, Lease>>,
    clock: crate::accounts::Clock,
    counter: AtomicU64,
    pub activity: crate::activity::Activity,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut f = File::create(&tmp)?;
    let r = f.write_all(data).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = r {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, path)?;
    sync_dir(path.parent().unwrap_or(Path::new(".")));
    Ok(())
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

/// `[a-z0-9_-]{1,32}` slug of a nickname, `None` when nothing usable is left.
/// Removes folders named `<anything>-YYYY-MM-DD` in `dir` older than `days`.
pub fn purge_old_dirs(dir: &Path, now: i64, days: i64) -> usize {
    let today = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default().date_naive();
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(d) = name.len().checked_sub(10).and_then(|i| name.get(i..)).and_then(|t| chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").ok()) else { continue };
        if (today - d).num_days() > days && fs::remove_dir_all(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

pub fn slugify(s: &str) -> Option<String> {
    let mut out = String::new();
    for c in s.trim().to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let out: String = out.trim_matches('-').chars().take(32).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { None } else { Some(out) }
}

/// ASCII-safe folder name for a title name; `None` when it cannot be sanitised (e.g. Chinese).
pub fn ascii_safe_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    let s: String = name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
        .collect();
    let s = s.trim().trim_end_matches('.').trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Replaces characters that must never appear in a listed file name.
pub fn clean_file_part(s: &str) -> String {
    s.chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect()
}

/// `"<profile name> - <YYYY.MM.DD @ HH.MM.SS> r<rev>.zip"`, server local time.
pub fn dav_file_name(profile_name: &str, saved_at: i64, rev: u64) -> String {
    use chrono::TimeZone;
    let t = chrono::Local
        .timestamp_opt(saved_at, 0)
        .single()
        .unwrap_or_else(|| chrono::Local.timestamp_opt(0, 0).unwrap());
    format!("{} - {} r{}.zip", clean_file_part(profile_name), t.format("%Y.%m.%d @ %H.%M.%S"), rev)
}

/// Nickname prefix of a JKSV file name `"<nickname> - <date>.zip"`.
pub fn rand_hex8() -> String {
    use std::io::Read;
    let mut b = [0u8; 4];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn nickname_from_filename(file: &str) -> String {
    let stem = file.rsplit_once('.').map(|x| x.0).unwrap_or(file);
    match stem.rsplit_once(" - ") {
        Some((nick, _)) => nick.trim().to_string(),
        None => String::new(),
    }
}

impl Registry {
    fn unique_id(&self, base: &str) -> String {
        let mut id = base.to_string();
        let mut n = 2;
        while self.pf.profiles.iter().any(|p| p.id == id) {
            let suffix = format!("-{n}");
            let keep: String = base.chars().take(32 - suffix.len()).collect();
            id = format!("{keep}{suffix}");
            n += 1;
        }
        id
    }

    fn create_profile(&mut self, name: &str, fallback_id: &str) -> Profile {
        let name = name.trim();
        let base = slugify(name).unwrap_or_else(|| fallback_id.to_string());
        let id = self.unique_id(&base);
        let p = Profile { id, name: if name.is_empty() { base } else { name.to_string() } };
        self.pf.profiles.push(p.clone());
        p
    }

    fn profile_by_name(&self, name: &str) -> Option<&Profile> {
        let key = name.trim().to_lowercase();
        self.pf.profiles.iter().find(|p| p.name.trim().to_lowercase() == key)
    }

    fn new_group_id(&self) -> String {
        loop {
            let id = format!("g-{}", rand_hex8());
            if !self.pf.profiles.iter().any(|p| p.id == id) {
                return id;
            }
        }
    }

    fn create_group(&mut self, name: &str) -> Profile {
        let p = Profile { id: self.new_group_id(), name: name.trim().to_string() };
        self.pf.profiles.push(p.clone());
        p
    }

    /// Maps (device, uid, nickname) to a group (DESIGN 8.1): an existing mapping stays; an
    /// unknown member goes to the device's pending group if none of its users is mapped yet,
    /// else to a new group of its own. Returns (group, changed).
    fn resolve(&mut self, device: &str, uid: &str, nickname: &str, pending: Option<&str>) -> (Profile, bool) {
        let nick = nickname.trim();
        let by_id = |r: &Registry, id: &str| r.pf.profiles.iter().find(|p| p.id == id).cloned();
        if let Some(i) = self.pf.map.iter().position(|e| e.device == device && e.uid == uid) {
            if let Some(p) = by_id(self, &self.pf.map[i].profile) {
                let mut changed = false;
                if !nick.is_empty() && self.pf.map[i].nickname != nick {
                    self.pf.map[i].nickname = nick.to_string();
                    changed = true;
                }
                return (p, changed);
            }
        }
        let device_has_users = self.pf.map.iter().any(|e| e.device == device && by_id(self, &e.profile).is_some());
        if !device_has_users {
            if let Some(p) = pending.and_then(|id| by_id(self, id)) {
                self.map_set(device, uid, &p.id, nick);
                return (p, true);
            }
        }
        let shown = if nick.is_empty() { format!("user-{}", &uid[..8.min(uid.len())]) } else { nick.to_string() };
        let p = self.create_group(&format!("{device} \u{b7} {shown}"));
        self.map_set(device, uid, &p.id, nick);
        (p, true)
    }

    fn nx2apple_is(&self, id: &str) -> bool {
        self.pf.extra.get("nx2apple").and_then(|v| v.get("group")).and_then(|v| v.as_str()) == Some(id)
    }

    fn map_set(&mut self, device: &str, uid: &str, profile: &str, nick: &str) {
        self.pf.map.retain(|e| !(e.device == device && e.uid == uid));
        self.pf.map.push(MapEntry { device: device.into(), uid: uid.into(), profile: profile.into(), nickname: nick.into() });
    }
}

impl Store {
    pub fn new(root: &Path, keep: usize, max_bytes: u64) -> Res<Store> {
        Store::with_clock(root, keep, max_bytes, crate::accounts::Clock::default())
    }

    pub fn with_clock(root: &Path, keep: usize, max_bytes: u64, clock: crate::accounts::Clock) -> Res<Store> {
        for d in ["saves", "tmp"] {
            fs::create_dir_all(root.join(d))?;
        }
        // leftovers of interrupted uploads
        if let Ok(rd) = fs::read_dir(root.join("tmp")) {
            for e in rd.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
        let mut reg = Registry::default();
        if let Ok(b) = fs::read(root.join("profiles.json")) {
            reg.pf = serde_json::from_slice(&b)?;
        }
        if let Ok(b) = fs::read(root.join("titles.json")) {
            reg.titles = serde_json::from_slice(&b)?;
        }
        if let Ok(b) = fs::read(root.join("pending.json")) {
            reg.pending = serde_json::from_slice(&b)?;
        }
        Ok(Store {
            root: root.to_path_buf(),
            keep,
            max_bytes,
            reg: Mutex::new(reg),
            locks: Mutex::new(HashMap::new()),
            leases: Mutex::new(HashMap::new()),
            clock,
            counter: AtomicU64::new(0),
            activity: crate::activity::Activity::new(root),
        })
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// Test hook: moves the store clock forward (lease expiry).
    pub fn advance_clock(&self, secs: i64) {
        self.clock.advance(secs);
    }

    /// A fresh path in `tmp/`.
    pub fn tmp_path(&self, prefix: &str) -> PathBuf {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        self.root.join("tmp").join(format!("{prefix}-{}-{n}-{t}", std::process::id()))
    }

    fn save_dir(&self, profile: &str, title: &str) -> PathBuf {
        self.root.join("saves").join(profile).join(title)
    }
    pub fn blob_path(&self, profile: &str, title: &str, rev: u64) -> PathBuf {
        self.save_dir(profile, title).join(format!("r{rev}.zip"))
    }

    fn persist_profiles(&self, r: &Registry) -> Res<()> {
        Ok(write_atomic(&self.root.join("profiles.json"), &serde_json::to_vec_pretty(&r.pf)?)?)
    }
    fn persist_titles(&self, r: &Registry) -> Res<()> {
        Ok(write_atomic(&self.root.join("titles.json"), &serde_json::to_vec_pretty(&r.titles)?)?)
    }
    fn persist_pending(&self, r: &Registry) -> Res<()> {
        Ok(write_atomic(&self.root.join("pending.json"), &serde_json::to_vec_pretty(&r.pending)?)?)
    }

    // ---------------- profiles ----------------

    /// Registers a console user and returns its group. `pending` = the device's pending group.
    pub fn register_user(&self, device: &str, uid: &str, nickname: &str, pending: Option<&str>) -> Res<Profile> {
        let mut r = lock(&self.reg);
        let (p, changed) = r.resolve(device, uid, nickname, pending);
        if changed {
            self.persist_profiles(&r)?;
        }
        Ok(p)
    }

    /// Group for a JKSV upload (DESIGN 8.1): uid known on any member, else a unique nickname
    /// match among members, else the `jksv` group.
    pub fn jksv_group(&self, uid: &str, nickname: &str) -> Res<Profile> {
        let mut r = lock(&self.reg);
        let find = |r: &Registry, id: &str| r.pf.profiles.iter().find(|p| p.id == id).cloned();
        if let Some(p) = r.pf.map.iter().filter(|e| e.uid == uid).find_map(|e| find(&r, &e.profile)) {
            return Ok(p);
        }
        let nick = nickname.trim().to_lowercase();
        if !nick.is_empty() {
            let hits: Vec<&MapEntry> = r.pf.map.iter().filter(|e| e.nickname.trim().to_lowercase() == nick).collect();
            if hits.len() == 1 {
                if let Some(p) = find(&r, &hits[0].profile) {
                    return Ok(p);
                }
            }
        }
        if let Some(p) = find(&r, "jksv") {
            return Ok(p);
        }
        let p = Profile { id: "jksv".into(), name: "JKSV \u{4e0a}\u{4f20}".into() };
        r.pf.profiles.push(p.clone());
        self.persist_profiles(&r)?;
        Ok(p)
    }

    pub fn nx2apple_group(&self) -> Option<String> {
        lock(&self.reg).pf.extra.get("nx2apple")?.get("group")?.as_str().map(|s| s.to_string())
    }

    pub fn create_group(&self, name: &str) -> Res<Profile> {
        let mut r = lock(&self.reg);
        let p = r.create_group(name);
        self.persist_profiles(&r)?;
        Ok(p)
    }

    /// Groups with members, title count and disk size (all revisions).
    pub fn groups(&self, last_seen: &dyn Fn(&str) -> i64) -> Vec<serde_json::Value> {
        let (profiles, map) = self.profiles();
        let nx = self.nx2apple_group();
        let ixs = self.all_indexes();
        profiles
            .iter()
            .map(|p| {
                let mine: Vec<&SaveIndex> = ixs.iter().filter(|i| i.profile == p.id).collect();
                let size: u64 = mine.iter().flat_map(|i| i.history.iter()).map(|r| r.size).sum();
                let members: Vec<_> = map
                    .iter()
                    .filter(|m| m.profile == p.id)
                    .map(|m| serde_json::json!({"device":m.device,"uid":m.uid,"nickname":m.nickname,"last_seen":last_seen(&m.device)}))
                    .collect();
                serde_json::json!({"id":p.id,"name":p.name,"members":members,"nx2apple":nx.as_deref() == Some(p.id.as_str()),"titles":mine.len(),"size":size})
            })
            .collect()
    }

    /// Deletes a group that has no members and is not the NX2Apple group. Without
    /// `with_saves` it must also have no saves (409); with it every save of the group is
    /// moved to the trash first (DESIGN 8.7). Returns the trash paths.
    pub fn delete_group(&self, id: &str, with_saves: bool) -> Res<Vec<String>> {
        let mut r = lock(&self.reg);
        if !r.pf.profiles.iter().any(|p| p.id == id) {
            return Err(StoreError::NotFound("group"));
        }
        if r.pf.map.iter().any(|m| m.profile == id) {
            return Err(StoreError::Busy("group still has members".into()));
        }
        if r.nx2apple_is(id) {
            return Err(StoreError::Busy("group is the NX2Apple group".into()));
        }
        if !with_saves && self.all_indexes().iter().any(|i| i.profile == id) {
            return Err(StoreError::Busy("group still has saves".into()));
        }
        let trash = self.trash_group_saves(id)?;
        r.pf.profiles.retain(|p| p.id != id);
        self.persist_profiles(&r)?;
        Ok(trash)
    }

    /// Moves every save of a group to the trash and removes its folder. Caller holds the
    /// registry lock (lock order: registry, then save lock; nothing takes them the other way).
    fn trash_group_saves(&self, id: &str) -> Res<Vec<String>> {
        let mut out = vec![];
        for ix in self.all_indexes().into_iter().filter(|i| i.profile == id) {
            match self.trash_game(id, &ix.title) {
                Ok(p) => out.push(p),
                Err(StoreError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let _ = fs::remove_dir_all(self.root.join("saves").join(id));
        Ok(out)
    }

    /// Removes the (device, uid) mappings of a device (`uid` None = all of its users) or of one
    /// user. The groups and their saves stay. With `drop_empty`, groups that lost a member and
    /// now have none are deleted too, saves moved to the trash, except the NX2Apple group and
    /// `jksv` (DESIGN 8.7). One registry lock, one atomic write of `profiles.json`.
    pub fn remove_members(&self, device: &str, uid: Option<&str>, drop_empty: bool) -> Res<MemberRemoval> {
        let mut r = lock(&self.reg);
        let (gone, keep): (Vec<MapEntry>, Vec<MapEntry>) = r.pf.map.clone().into_iter().partition(|m| m.device == device && uid.is_none_or(|u| m.uid == u));
        let mut rem = MemberRemoval { members: vec![], groups: vec![] };
        if gone.is_empty() {
            return Ok(rem);
        }
        let mut drop_ids: Vec<String> = vec![];
        if drop_empty {
            for m in &gone {
                let live = keep.iter().any(|k| k.profile == m.profile);
                let known = r.pf.profiles.iter().any(|p| p.id == m.profile);
                if !live && known && m.profile != "jksv" && !r.nx2apple_is(&m.profile) && !drop_ids.contains(&m.profile) {
                    drop_ids.push(m.profile.clone());
                }
            }
        }
        for id in &drop_ids {
            let name = r.pf.profiles.iter().find(|p| &p.id == id).map(|p| p.name.clone()).unwrap_or_default();
            let trash = self.trash_group_saves(id)?;
            rem.groups.push(DroppedGroup { id: id.clone(), name, trash });
        }
        r.pf.map = keep;
        r.pf.profiles.retain(|p| !drop_ids.contains(&p.id));
        self.persist_profiles(&r)?;
        rem.members = gone;
        Ok(rem)
    }

    pub fn profiles(&self) -> (Vec<Profile>, Vec<MapEntry>) {
        let r = lock(&self.reg);
        (r.pf.profiles.clone(), r.pf.map.clone())
    }

    pub fn profile(&self, id: &str) -> Option<Profile> {
        lock(&self.reg).pf.profiles.iter().find(|p| p.id == id).cloned()
    }

    /// Moves (device, uid) to a group given by id or name (created if new). With `carry`, every
    /// title the old group has and the new one lacks is copied over as the new group's first
    /// revision. Returns the group and the number of carried titles.
    pub fn map_user(&self, device: &str, uid: &str, profile: &str, carry: bool) -> Res<(Profile, usize)> {
        let (p, old) = {
            let mut r = lock(&self.reg);
            let p = match r.pf.profiles.iter().find(|p| p.id == profile).cloned().or_else(|| r.profile_by_name(profile).cloned()) {
                Some(p) => p,
                None => r.create_profile(profile, &format!("user-{}", &uid[..8.min(uid.len())])),
            };
            let cur = r.pf.map.iter().find(|e| e.device == device && e.uid == uid).cloned();
            let nick = cur.as_ref().map(|e| e.nickname.clone()).unwrap_or_default();
            let old = cur.and_then(|e| r.pf.profiles.iter().find(|p| p.id == e.profile).cloned());
            r.map_set(device, uid, &p.id, &nick);
            self.persist_profiles(&r)?;
            (p, old)
        };
        let mut carried = 0;
        if let Some(old) = old.filter(|o| carry && o.id != p.id) {
            carried = self.carry_saves(&old, &p)?;
        }
        Ok((p, carried))
    }

    fn carry_saves(&self, old: &Profile, new: &Profile) -> Res<usize> {
        let mut n = 0;
        for ix in self.all_indexes().into_iter().filter(|i| i.profile == old.id) {
            let Some(head) = ix.head().cloned() else { continue };
            if self.read_index(&new.id, &ix.title)?.is_some_and(|x| x.head().is_some()) {
                continue;
            }
            let tmp = self.tmp_path("carry");
            let res = (|| -> Res<Commit> {
                fs::copy(self.blob_path(&old.id, &ix.title, head.rev), &tmp)?;
                File::open(&tmp)?.sync_all()?;
                self.commit(
                    &CommitReq {
                        profile: new.id.clone(),
                        title: ix.title.clone(),
                        zip_sha: head.zip_sha.clone(),
                        content: head.content.clone(),
                        size: head.size,
                        base_rev: 0,
                        force: false,
                        device: head.device.clone(),
                        uid: head.uid.clone(),
                        saved_at: Some(head.saved_at),
                        note: format!("\u{5e76}\u{5165}\u{81ea} {}", old.name),
                        coalesce: None,
                    },
                    &tmp,
                )
            })();
            let _ = fs::remove_file(&tmp);
            if matches!(res?, Commit::Stored(_)) {
                n += 1;
            }
        }
        Ok(n)
    }

    pub fn rename_profile(&self, id: &str, name: &str) -> Res<Profile> {
        let mut r = lock(&self.reg);
        let p = r.pf.profiles.iter_mut().find(|p| p.id == id).ok_or(StoreError::NotFound("profile"))?;
        p.name = name.trim().to_string();
        let p = p.clone();
        self.persist_profiles(&r)?;
        Ok(p)
    }

    // ---------------- titles ----------------

    /// Every title with a name or alias in this tenant's `titles.json`.
    pub fn title_ids(&self) -> Vec<String> {
        lock(&self.reg).titles.keys().cloned().collect()
    }

    pub fn title_name(&self, title: &str) -> String {
        lock(&self.reg).titles.get(title).map(|t| t.name.clone()).unwrap_or_default()
    }

    pub fn set_title(&self, title: &str, name: Option<&str>, aliases: &[String]) -> Res<()> {
        let mut r = lock(&self.reg);
        let t = r.titles.entry(title.to_string()).or_default();
        if let Some(n) = name {
            t.name = n.trim().to_string();
        }
        for a in aliases {
            if !t.aliases.contains(a) {
                t.aliases.push(a.clone());
            }
        }
        self.persist_titles(&r)
    }

    /// A JKSV folder `folder` held a zip for `title`: remember it as an alias (and as the title
    /// name if there is none yet). Pending entries of that name are consumed.
    pub fn note_alias(&self, title: &str, folder: &str) -> Res<()> {
        let mut r = lock(&self.reg);
        let before = r.pending.len();
        r.pending.retain(|p| !p.eq_ignore_ascii_case(folder));
        let mut titles_changed = false;
        if !is_hex(&folder.to_lowercase(), 16) {
            for (k, t) in r.titles.iter_mut() {
                if k != title && t.aliases.iter().any(|a| a == folder) {
                    t.aliases.retain(|a| a != folder);
                    titles_changed = true;
                }
            }
            let t = r.titles.entry(title.to_string()).or_default();
            if !t.aliases.iter().any(|a| a == folder) {
                t.aliases.push(folder.to_string());
                titles_changed = true;
            }
            if t.name.is_empty() {
                t.name = folder.to_string();
                titles_changed = true;
            }
        }
        if r.pending.len() != before {
            self.persist_pending(&r)?;
        }
        if titles_changed {
            self.persist_titles(&r)?;
        }
        Ok(())
    }

    pub fn add_pending(&self, name: &str) -> Res<()> {
        let mut r = lock(&self.reg);
        if !r.pending.iter().any(|p| p == name) {
            r.pending.push(name.to_string());
            self.persist_pending(&r)?;
        }
        Ok(())
    }

    // ---------------- reading saves ----------------

    pub fn read_index(&self, profile: &str, title: &str) -> Res<Option<SaveIndex>> {
        match fs::read(self.save_dir(profile, title).join("meta.json")) {
            Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn all_indexes(&self) -> Vec<SaveIndex> {
        let mut out = vec![];
        let Ok(profiles) = fs::read_dir(self.root.join("saves")) else { return out };
        for p in profiles.flatten() {
            let pn = p.file_name().to_string_lossy().to_string();
            if !valid_slug(&pn) {
                continue;
            }
            let Ok(titles) = fs::read_dir(p.path()) else { continue };
            for t in titles.flatten() {
                let tn = t.file_name().to_string_lossy().to_string();
                if !valid_title(&tn) {
                    continue;
                }
                if let Ok(Some(ix)) = self.read_index(&pn, &tn) {
                    if ix.head().is_some() {
                        out.push(ix);
                    }
                }
            }
        }
        out
    }

    pub fn list_heads(&self, profile: Option<&str>) -> Vec<HeadInfo> {
        let mut out = vec![];
        for ix in self.all_indexes() {
            if profile.is_some_and(|p| p != ix.profile) {
                continue;
            }
            let h = ix.head().unwrap().clone();
            out.push(HeadInfo {
                profile_name: self.profile(&ix.profile).map(|p| p.name).unwrap_or_else(|| ix.profile.clone()),
                title_name: self.title_name(&ix.title),
                lease: self.lease(&ix.profile, &ix.title),
                profile: ix.profile.clone(),
                title: ix.title.clone(),
                rev: h.rev,
                content: h.content,
                zip_sha: h.zip_sha,
                size: h.size,
                saved_at: h.saved_at,
                uploaded_at: h.uploaded_at,
                device: h.device,
                revisions: ix.history.len(),
            });
        }
        out.sort_by(|a, b| b.uploaded_at.cmp(&a.uploaded_at).then(a.profile.cmp(&b.profile)).then(a.title.cmp(&b.title)));
        out
    }

    // ---------------- leases ----------------

    fn lkey(profile: &str, title: &str) -> String {
        format!("{profile}/{title}")
    }

    pub fn lease(&self, profile: &str, title: &str) -> Option<Lease> {
        let now = self.now();
        lock(&self.leases).get(&Self::lkey(profile, title)).filter(|l| l.expires > now).cloned()
    }

    pub fn held_by_other(&self, profile: &str, title: &str, device: &str) -> Option<Lease> {
        self.lease(profile, title).filter(|l| l.device != device)
    }

    pub fn take_lease(&self, profile: &str, title: &str, device: &str) -> Res<Lease> {
        if let Some(l) = self.held_by_other(profile, title, device) {
            return Err(StoreError::Locked(l));
        }
        let l = Lease { device: device.to_string(), expires: self.now() + LEASE_SECS };
        lock(&self.leases).insert(Self::lkey(profile, title), l.clone());
        Ok(l)
    }

    pub fn release_lease(&self, profile: &str, title: &str, device: &str) {
        let mut m = lock(&self.leases);
        let k = Self::lkey(profile, title);
        if m.get(&k).is_some_and(|l| l.device == device) {
            m.remove(&k);
        }
    }

    // ---------------- writing saves ----------------

    fn save_lock(&self, profile: &str, title: &str) -> Arc<Mutex<()>> {
        lock(&self.locks).entry(Self::lkey(profile, title)).or_default().clone()
    }

    /// Stores `tmp` (already validated by the caller) as a new revision. `tmp` is moved on
    /// success; on `Unchanged`/errors it is left for the caller to delete.
    pub fn commit(&self, req: &CommitReq, tmp: &Path) -> Res<Commit> {
        let l = self.save_lock(&req.profile, &req.title);
        let _g = lock(&l);
        let ix = self.read_index(&req.profile, &req.title)?;
        self.commit_locked(ix, req, tmp)
    }

    fn commit_locked(&self, ix: Option<SaveIndex>, req: &CommitReq, tmp: &Path) -> Res<Commit> {
        let mut ix = ix.unwrap_or(SaveIndex { profile: req.profile.clone(), title: req.title.clone(), rev: 0, next_rev: 1, history: vec![] });
        if let Some(h) = ix.head() {
            if h.content == req.content {
                return Ok(Commit::Unchanged(h.clone()));
            }
            if !req.force && req.base_rev != h.rev {
                return Err(StoreError::Conflict(h.clone()));
            }
        }
        let now = self.now();
        let rev = Revision {
            rev: ix.next_rev,
            zip_sha: req.zip_sha.clone(),
            content: req.content.clone(),
            size: req.size,
            saved_at: req.saved_at.filter(|t| *t > 0).unwrap_or(now),
            uploaded_at: now,
            device: req.device.clone(),
            uid: req.uid.clone(),
            note: req.note.clone(),
            pinned: false,
        };
        // coalescing: the head is replaced when it came from the same device a moment ago
        let replaced = match (&req.coalesce, ix.head()) {
            (Some(c), Some(h)) if h.device == c.device && !h.pinned && now - h.uploaded_at < c.window_secs => Some(h.rev),
            _ => None,
        };
        fs::create_dir_all(self.save_dir(&req.profile, &req.title))?;
        fs::rename(tmp, self.blob_path(&req.profile, &req.title, rev.rev))?;
        ix.next_rev += 1;
        ix.rev = rev.rev;
        ix.history.push(rev.clone());
        let mut drop_revs = vec![];
        if let Some(old) = replaced {
            ix.history.retain(|r| r.rev != old);
            drop_revs.push(old);
        }
        // retention keeps the newest `keep` revisions; the head and pinned ones are exempt
        while self.keep > 0 && ix.history.len() > self.keep {
            match ix.history.iter().position(|r| r.rev != ix.rev && !r.pinned) {
                Some(i) => drop_revs.push(ix.history.remove(i).rev),
                None => break,
            }
        }
        let dir = self.save_dir(&req.profile, &req.title);
        write_atomic(&dir.join("meta.json"), &serde_json::to_vec_pretty(&ix)?)?;
        for r in drop_revs {
            let _ = fs::remove_file(self.blob_path(&req.profile, &req.title, r));
        }
        Ok(match replaced {
            Some(old) => Commit::Replaced(rev, old),
            None => Commit::Stored(rev),
        })
    }

    /// Opens the blob of a revision (None = head).
    pub fn open_rev(&self, profile: &str, title: &str, rev: Option<u64>) -> Res<(File, Revision)> {
        let ix = self.read_index(profile, title)?.ok_or(StoreError::NotFound("save"))?;
        let r = match rev {
            Some(n) => ix.find(n),
            None => ix.head(),
        }
        .ok_or(StoreError::NotFound("revision"))?
        .clone();
        let f = File::open(self.blob_path(profile, title, r.rev)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { StoreError::NotFound("revision") } else { e.into() }
        })?;
        Ok((f, r))
    }

    pub fn rollback(&self, profile: &str, title: &str, rev: u64, device: &str) -> Res<Commit> {
        let l = self.save_lock(profile, title);
        let _g = lock(&l);
        let ix = self.read_index(profile, title)?.ok_or(StoreError::NotFound("save"))?;
        let r = ix.find(rev).ok_or(StoreError::NotFound("revision"))?.clone();
        if ix.head().is_some_and(|h| h.content == r.content) {
            return Ok(Commit::Unchanged(ix.head().unwrap().clone()));
        }
        let tmp = self.tmp_path("rb");
        let res = (|| -> Res<Commit> {
            fs::copy(self.blob_path(profile, title, rev), &tmp)?;
            File::open(&tmp)?.sync_all()?;
            let req = CommitReq {
                profile: profile.into(),
                title: title.into(),
                zip_sha: r.zip_sha.clone(),
                content: r.content.clone(),
                size: r.size,
                base_rev: ix.rev,
                force: true,
                device: device.into(),
                uid: r.uid.clone(),
                saved_at: Some(r.saved_at),
                note: format!("rollback to r{rev}"),
                coalesce: None,
            };
            self.commit_locked(Some(ix.clone()), &req, &tmp)
        })();
        let _ = fs::remove_file(&tmp);
        res
    }

    pub fn delete_rev(&self, profile: &str, title: &str, rev: u64) -> Res<()> {
        let l = self.save_lock(profile, title);
        let _g = lock(&l);
        let mut ix = self.read_index(profile, title)?.ok_or(StoreError::NotFound("save"))?;
        if ix.find(rev).is_none() {
            return Err(StoreError::NotFound("revision"));
        }
        if ix.rev == rev {
            return Err(StoreError::HeadRev);
        }
        ix.history.retain(|r| r.rev != rev);
        write_atomic(&self.save_dir(profile, title).join("meta.json"), &serde_json::to_vec_pretty(&ix)?)?;
        let _ = fs::remove_file(self.blob_path(profile, title, rev));
        Ok(())
    }

    // ---------------- save management (DESIGN 8.6) ----------------

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Appends an activity event (`device`/`group`/`title` may be empty).
    pub fn log(&self, kind: &str, device: &str, group: &str, title: &str, rev: Option<u64>, detail: &str) {
        self.activity.log(&crate::activity::Event {
            at: self.now(),
            kind: kind.into(),
            device: device.into(),
            group: group.into(),
            title: title.into(),
            rev,
            detail: detail.into(),
        });
    }

    /// Admin: clears any lease. Returns the cleared lease.
    pub fn clear_lease(&self, profile: &str, title: &str) -> Option<Lease> {
        let now = self.now();
        lock(&self.leases).remove(&Self::lkey(profile, title)).filter(|l| l.expires > now)
    }

    /// Sets the note and/or the pinned flag of a revision.
    pub fn edit_rev(&self, profile: &str, title: &str, rev: u64, note: Option<&str>, pinned: Option<bool>) -> Res<Revision> {
        let l = self.save_lock(profile, title);
        let _g = lock(&l);
        let mut ix = self.read_index(profile, title)?.ok_or(StoreError::NotFound("save"))?;
        let r = ix.history.iter_mut().find(|r| r.rev == rev).ok_or(StoreError::NotFound("revision"))?;
        if let Some(n) = note {
            r.note = n.to_string();
        }
        if let Some(p) = pinned {
            r.pinned = p;
        }
        let r = r.clone();
        write_atomic(&self.save_dir(profile, title).join("meta.json"), &serde_json::to_vec_pretty(&ix)?)?;
        Ok(r)
    }

    /// Moves a whole save (all revisions) to `trash/<UTC date>/<profile>/<title>`.
    pub fn trash_game(&self, profile: &str, title: &str) -> Res<String> {
        let l = self.save_lock(profile, title);
        let _g = lock(&l);
        let dir = self.save_dir(profile, title);
        if !dir.join("meta.json").exists() {
            return Err(StoreError::NotFound("save"));
        }
        let date = chrono::DateTime::from_timestamp(self.now(), 0).unwrap_or_default().format("%Y-%m-%d").to_string();
        let parent = self.root.join("trash").join(&date).join(profile);
        fs::create_dir_all(&parent)?;
        let mut dest = parent.join(title);
        let mut n = 2;
        while dest.exists() {
            dest = parent.join(format!("{title}-{n}"));
            n += 1;
        }
        fs::rename(&dir, &dest)?;
        sync_dir(dir.parent().unwrap_or(Path::new(".")));
        lock(&self.leases).remove(&Self::lkey(profile, title));
        Ok(format!("trash/{date}/{profile}/{}", dest.file_name().unwrap_or_default().to_string_lossy()))
    }

    /// Removes `trash/<date>` folders older than 30 days. Returns how many were removed.
    pub fn purge_trash(&self) -> usize {
        let today = chrono::DateTime::from_timestamp(self.now(), 0).unwrap_or_default().date_naive();
        let mut n = 0;
        let Ok(rd) = fs::read_dir(self.root.join("trash")) else { return 0 };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(d) = chrono::NaiveDate::parse_from_str(&name, "%Y-%m-%d") else { continue };
            if (today - d).num_days() > TRASH_DAYS && fs::remove_dir_all(e.path()).is_ok() {
                n += 1;
            }
        }
        n
    }

    /// The size in bytes of everything under `saves/` (quota display).
    pub fn saves_bytes(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            let Ok(rd) = fs::read_dir(p) else { return 0 };
            rd.flatten().map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => walk(&e.path()),
                Ok(m) => m.len(),
                Err(_) => 0,
            }).sum()
        }
        walk(&self.root.join("saves"))
    }

    /// `.nx_save_meta.bin` of the head revision, if it can be read.
    pub fn head_meta_bytes(&self, profile: &str, title: &str) -> Option<Vec<u8>> {
        use std::io::Read;
        let ix = self.read_index(profile, title).ok()??;
        let h = ix.head()?;
        let f = File::open(self.blob_path(profile, title, h.rev)).ok()?;
        let mut za = zip::ZipArchive::new(f).ok()?;
        let mut e = za.by_name(crate::archive::META_NAME).ok()?;
        let mut b = vec![];
        e.by_ref().take(4096).read_to_end(&mut b).ok()?;
        Some(b)
    }

    /// Copies the head of `from` to become the new head of `to` (force semantics).
    pub fn copy_head(&self, from: &Profile, to: &Profile, title: &str, device: &str) -> Res<Commit> {
        let ix = self.read_index(&from.id, title)?.ok_or(StoreError::NotFound("save"))?;
        let head = ix.head().ok_or(StoreError::NotFound("save"))?.clone();
        let tmp = self.tmp_path("copy");
        let res = (|| -> Res<Commit> {
            fs::copy(self.blob_path(&from.id, title, head.rev), &tmp)?;
            File::open(&tmp)?.sync_all()?;
            self.commit(
                &CommitReq {
                    profile: to.id.clone(),
                    title: title.into(),
                    zip_sha: head.zip_sha.clone(),
                    content: head.content.clone(),
                    size: head.size,
                    base_rev: 0,
                    force: true,
                    device: device.into(),
                    uid: head.uid.clone(),
                    saved_at: Some(head.saved_at),
                    note: format!("\u{590d}\u{5236}\u{81ea} {}", from.name),
                    coalesce: None,
                },
                &tmp,
            )
        })();
        let _ = fs::remove_file(&tmp);
        res
    }

    /// Points NX2Apple at a group (or switches it off with `None`). The group must exist.
    pub fn set_nx2apple_group(&self, group: Option<&str>) -> Res<()> {
        let mut r = lock(&self.reg);
        match group {
            Some(g) => {
                if !r.pf.profiles.iter().any(|p| p.id == g) {
                    return Err(StoreError::NotFound("group"));
                }
                r.pf.extra.insert("nx2apple".into(), serde_json::json!({ "group": g }));
            }
            None => {
                r.pf.extra.remove("nx2apple");
            }
        }
        self.persist_profiles(&r)
    }

    /// Disk usage per group and title (all revisions).
    pub fn usage(&self) -> serde_json::Value {
        let (profiles, _) = self.profiles();
        let ixs = self.all_indexes();
        let mut total = 0u64;
        let mut groups = vec![];
        for p in &profiles {
            let mut titles = vec![];
            let mut gsize = 0u64;
            for ix in ixs.iter().filter(|i| i.profile == p.id) {
                let size: u64 = ix.history.iter().map(|r| r.size).sum();
                gsize += size;
                titles.push(serde_json::json!({"title":ix.title,"title_name":self.title_name(&ix.title),"size":size,"revisions":ix.history.len()}));
            }
            titles.sort_by(|a, b| b["size"].as_u64().cmp(&a["size"].as_u64()));
            total += gsize;
            groups.push(serde_json::json!({"id":p.id,"name":p.name,"size":gsize,"titles":titles}));
        }
        serde_json::json!({"total_size":total,"groups":groups})
    }

    // ---------------- JKSV (WebDAV) view ----------------

    /// Titles that have at least one save, with the newest upload time.
    fn titles_with_saves(&self) -> BTreeMap<String, i64> {
        let mut m: BTreeMap<String, i64> = BTreeMap::new();
        for ix in self.all_indexes() {
            let t = ix.history.iter().map(|r| r.uploaded_at).max().unwrap_or(0);
            let e = m.entry(ix.title).or_insert(0);
            *e = (*e).max(t);
        }
        m
    }

    /// Top-level folders of `/dav/`: (name, mtime).
    pub fn dav_folders(&self) -> Vec<(String, i64)> {
        let with = self.titles_with_saves();
        let r = lock(&self.reg);
        let mut out: BTreeMap<String, i64> = BTreeMap::new();
        let now = self.now();
        for (t, m) in &with {
            out.insert(t.to_uppercase(), *m);
            if let Some(n) = r.titles.get(t).and_then(|i| ascii_safe_name(&i.name)) {
                out.entry(n).or_insert(*m);
            }
        }
        for (t, info) in &r.titles {
            for a in &info.aliases {
                out.entry(a.clone()).or_insert(with.get(t).copied().unwrap_or(now));
            }
        }
        for p in &r.pending {
            out.entry(p.clone()).or_insert(now);
        }
        out.into_iter().collect()
    }

    /// Resolves a folder name (as seen in `/dav/<name>/`).
    pub fn dav_resolve(&self, name: &str) -> Option<DavFolder> {
        let with = self.titles_with_saves();
        let r = lock(&self.reg);
        let lower = name.to_lowercase();
        if is_hex(&lower, 16) {
            if let Some(m) = with.get(&lower) {
                return Some(DavFolder { title: Some(lower), mtime: *m });
            }
            if r.pending.iter().any(|p| p.eq_ignore_ascii_case(name)) {
                return Some(DavFolder { title: Some(lower), mtime: self.now() });
            }
            return None;
        }
        for (t, info) in &r.titles {
            if info.aliases.iter().any(|a| a == name) {
                return Some(DavFolder { title: Some(t.clone()), mtime: with.get(t).copied().unwrap_or(self.now()) });
            }
        }
        for (t, m) in &with {
            if r.titles.get(t).and_then(|i| ascii_safe_name(&i.name)).as_deref() == Some(name) {
                return Some(DavFolder { title: Some(t.clone()), mtime: *m });
            }
        }
        if r.pending.iter().any(|p| p == name) {
            return Some(DavFolder { title: None, mtime: self.now() });
        }
        None
    }

    /// Every revision of every profile of `title`, newest first.
    pub fn dav_entries(&self, title: &str) -> Vec<DavEntry> {
        let names: HashMap<String, String> = lock(&self.reg).pf.profiles.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
        let mut out = vec![];
        let mut seen = BTreeSet::new();
        for ix in self.all_indexes().into_iter().filter(|i| i.title == title) {
            let pname = names.get(&ix.profile).cloned().unwrap_or_else(|| ix.profile.clone());
            for r in &ix.history {
                let mut name = dav_file_name(&pname, r.saved_at, r.rev);
                if !seen.insert(name.clone()) {
                    // two profiles with the same display name: keep names unique
                    name = name.replace(&format!(" r{}.zip", r.rev), &format!(" r{} [{}].zip", r.rev, ix.profile));
                    seen.insert(name.clone());
                }
                out.push(DavEntry { name, profile: ix.profile.clone(), title: ix.title.clone(), rev: r.clone() });
            }
        }
        out.sort_by(|a, b| b.rev.uploaded_at.cmp(&a.rev.uploaded_at).then(b.rev.rev.cmp(&a.rev.rev)));
        out
    }

    /// Is `rev` the head of its save?
    pub fn is_head(&self, e: &DavEntry) -> bool {
        self.read_index(&e.profile, &e.title).ok().flatten().is_some_and(|ix| ix.rev == e.rev.rev)
    }
}
