//! Play time per tenant (DESIGN 9.4): sessions reported by consoles, the consoles' own
//! lifetime totals, and the user's collections / hidden games.

use crate::store::{valid_title, valid_uid, write_atomic};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// 2017-03-01 (Switch launch), earliest accepted session start.
pub const EARLIEST: i64 = 1_488_326_400;
pub const MAX_SESSION_SECS: i64 = 48 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    pub device: String,
    pub uid: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    pub secs: i64,
    #[serde(default = "src_console")]
    pub src: String,
    /// tombstone (a deleted session; kept so a console re-sending it stays deleted)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}
fn src_console() -> String {
    "console".into()
}

impl Session {
    pub fn key(&self) -> (String, String, String, i64) {
        (self.device.clone(), self.uid.clone(), self.title.clone(), self.start)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Total {
    pub device: String,
    pub uid: String,
    pub title: String,
    pub playtime_s: i64,
    #[serde(default)]
    pub launches: i64,
    #[serde(default)]
    pub first: i64,
    #[serde(default)]
    pub last: i64,
    #[serde(default)]
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub titles: Vec<String>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct CollFile {
    #[serde(default)]
    collections: Vec<Collection>,
    #[serde(default)]
    hidden: BTreeSet<String>,
    /// the user's own names for titles (homebrew without a scraped name, etc.)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<String, String>,
}

#[derive(Default)]
struct Inner {
    sessions: Vec<Session>,
    keys: HashMap<(String, String, String, i64), usize>,
    totals: Vec<Total>,
    coll: CollFile,
}

pub struct Playtime {
    dir: PathBuf,
    coll_path: PathBuf,
    inner: Mutex<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Accepted,
    Duplicate,
    Rejected(String),
}

/// Validation of a session as reported (DESIGN 9.4).
pub fn check_session(s: &Session, now: i64) -> Result<(), String> {
    if !valid_uid(&s.uid) {
        return Err("invalid uid".into());
    }
    if !valid_title(&s.title) {
        return Err("invalid title".into());
    }
    if s.device.is_empty() || s.device.chars().count() > 32 {
        return Err("invalid device".into());
    }
    if s.start < EARLIEST || s.end < s.start || s.end > now + 86400 {
        return Err("start/end out of range".into());
    }
    if s.secs <= 0 || s.secs > s.end - s.start + 60 || s.secs > MAX_SESSION_SECS {
        return Err("secs out of range".into());
    }
    Ok(())
}

impl Playtime {
    pub fn open(tenant_dir: &Path) -> Playtime {
        let dir = tenant_dir.join("playtime");
        let mut i = Inner::default();
        if let Ok(s) = fs::read_to_string(dir.join("sessions.jsonl")) {
            for l in s.lines() {
                let Ok(x) = serde_json::from_str::<Session>(l) else { continue };
                // later lines win (a tombstone after the session)
                match i.keys.get(&x.key()) {
                    Some(&n) => i.sessions[n] = x,
                    None => {
                        i.keys.insert(x.key(), i.sessions.len());
                        i.sessions.push(x);
                    }
                }
            }
        }
        if let Ok(b) = fs::read(dir.join("totals.json")) {
            i.totals = serde_json::from_slice(&b).unwrap_or_default();
        }
        let coll_path = tenant_dir.join("collections.json");
        if let Ok(b) = fs::read(&coll_path) {
            i.coll = serde_json::from_slice(&b).unwrap_or_default();
        }
        Playtime { dir, coll_path, inner: Mutex::new(i) }
    }

    fn append(&self, lines: &[Session]) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut buf = Vec::new();
        for s in lines {
            serde_json::to_writer(&mut buf, s)?;
            buf.push(b'\n');
        }
        let mut f = OpenOptions::new().create(true).append(true).open(self.dir.join("sessions.jsonl"))?;
        f.write_all(&buf)?;
        f.sync_data()
    }

    /// Adds sessions; returns one verdict per input.
    pub fn add_sessions(&self, list: Vec<Session>, now: i64) -> std::io::Result<Vec<Verdict>> {
        let mut i = lock(&self.inner);
        let mut out = Vec::with_capacity(list.len());
        let mut new = Vec::new();
        let mut seen = HashSet::new();
        for s in list {
            if let Err(e) = check_session(&s, now) {
                out.push(Verdict::Rejected(e));
                continue;
            }
            if i.keys.contains_key(&s.key()) || !seen.insert(s.key()) {
                out.push(Verdict::Duplicate);
                continue;
            }
            out.push(Verdict::Accepted);
            new.push(s);
        }
        if !new.is_empty() {
            self.append(&new)?;
            for s in new {
                let n = i.sessions.len();
                i.keys.insert(s.key(), n);
                i.sessions.push(s);
            }
        }
        Ok(out)
    }

    /// Deletes (tombstones) a session. False when unknown.
    pub fn delete_session(&self, device: &str, uid: &str, title: &str, start: i64) -> std::io::Result<bool> {
        let mut i = lock(&self.inner);
        let k = (device.to_string(), uid.to_string(), title.to_string(), start);
        let Some(&n) = i.keys.get(&k) else { return Ok(false) };
        if i.sessions[n].deleted {
            return Ok(false);
        }
        let mut t = i.sessions[n].clone();
        t.deleted = true;
        self.append(std::slice::from_ref(&t))?;
        i.sessions[n] = t;
        Ok(true)
    }

    /// Live (non-deleted) sessions.
    pub fn sessions(&self) -> Vec<Session> {
        lock(&self.inner).sessions.iter().filter(|s| !s.deleted).cloned().collect()
    }

    /// Replaces the totals of `device` for the (uid, title) pairs given (last report wins).
    pub fn set_totals(&self, device: &str, list: Vec<Total>, now: i64) -> std::io::Result<usize> {
        let mut i = lock(&self.inner);
        let mut n = 0;
        for mut t in list {
            if !valid_uid(&t.uid) || !valid_title(&t.title) || t.playtime_s < 0 || t.playtime_s > 100 * 365 * 86400 {
                continue;
            }
            t.device = device.to_string();
            t.at = now;
            i.totals.retain(|x| !(x.device == t.device && x.uid == t.uid && x.title == t.title));
            i.totals.push(t);
            n += 1;
        }
        fs::create_dir_all(&self.dir)?;
        write_atomic(&self.dir.join("totals.json"), &serde_json::to_vec(&i.totals).unwrap())?;
        Ok(n)
    }

    pub fn totals(&self) -> Vec<Total> {
        lock(&self.inner).totals.clone()
    }

    /// Titles with any play data.
    pub fn titles(&self) -> BTreeSet<String> {
        let i = lock(&self.inner);
        i.sessions.iter().filter(|s| !s.deleted).map(|s| s.title.clone()).chain(i.totals.iter().map(|t| t.title.clone())).collect()
    }

    // ---------------- collections ----------------

    fn save_coll(&self, c: &CollFile) -> std::io::Result<()> {
        write_atomic(&self.coll_path, &serde_json::to_vec_pretty(c).unwrap())
    }

    pub fn collections(&self) -> Vec<Collection> {
        lock(&self.inner).coll.collections.clone()
    }

    pub fn hidden(&self) -> BTreeSet<String> {
        lock(&self.inner).coll.hidden.clone()
    }

    pub fn create_collection(&self, name: &str, titles: Vec<String>) -> std::io::Result<Collection> {
        let mut i = lock(&self.inner);
        let c = Collection { id: format!("c-{}", crate::store::rand_hex8()), name: name.to_string(), titles: clean_titles(titles) };
        i.coll.collections.push(c.clone());
        self.save_coll(&i.coll)?;
        Ok(c)
    }

    pub fn update_collection(&self, id: &str, name: Option<String>, titles: Option<Vec<String>>) -> std::io::Result<Option<Collection>> {
        let mut i = lock(&self.inner);
        let Some(c) = i.coll.collections.iter_mut().find(|c| c.id == id) else { return Ok(None) };
        if let Some(n) = name {
            c.name = n;
        }
        if let Some(t) = titles {
            c.titles = clean_titles(t);
        }
        let c = c.clone();
        self.save_coll(&i.coll)?;
        Ok(Some(c))
    }

    pub fn delete_collection(&self, id: &str) -> std::io::Result<bool> {
        let mut i = lock(&self.inner);
        let n = i.coll.collections.len();
        i.coll.collections.retain(|c| c.id != id);
        if i.coll.collections.len() == n {
            return Ok(false);
        }
        self.save_coll(&i.coll)?;
        Ok(true)
    }

    pub fn names(&self) -> BTreeMap<String, String> {
        lock(&self.inner).coll.names.clone()
    }

    /// Sets (or with an empty name clears) the user's own name for a title.
    pub fn set_name(&self, title: &str, name: &str) -> std::io::Result<()> {
        let mut i = lock(&self.inner);
        let name: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(200).collect();
        if name.is_empty() {
            i.coll.names.remove(title);
        } else {
            i.coll.names.insert(title.to_string(), name);
        }
        self.save_coll(&i.coll)
    }

    pub fn set_hidden(&self, title: &str, hidden: bool) -> std::io::Result<()> {
        let mut i = lock(&self.inner);
        if hidden {
            i.coll.hidden.insert(title.to_string());
        } else {
            i.coll.hidden.remove(title);
        }
        self.save_coll(&i.coll)
    }
}

fn clean_titles(t: Vec<String>) -> Vec<String> {
    let mut v: Vec<String> = t.into_iter().map(|s| s.to_lowercase()).filter(|s| valid_title(s)).collect();
    v.sort();
    v.dedup();
    v.truncate(5000);
    v
}

// ---------------- aggregation ----------------

/// Splits `[start, start+secs)` (active time spread evenly over the wall-clock span) into
/// pieces at the boundaries produced by `next_boundary(t) -> first boundary > t`.
/// Returns (piece start, seconds).
pub fn split_span(start: i64, end: i64, secs: i64, next_boundary: &dyn Fn(i64) -> i64) -> Vec<(i64, f64)> {
    let span = (end - start).max(1);
    let ratio = secs as f64 / span as f64;
    if end <= start {
        return vec![(start, secs as f64)];
    }
    let mut out = vec![];
    let mut t = start;
    while t < end {
        let b = next_boundary(t).min(end);
        out.push((t, (b - t) as f64 * ratio));
        if b <= t {
            break;
        }
        t = b;
    }
    out
}

/// Local-time helpers with a fixed offset (`tzo` = JS getTimezoneOffset(), minutes west).
#[derive(Clone, Copy)]
pub struct Tz {
    /// seconds to add to UTC to get local
    off: i64,
}
impl Tz {
    pub fn from_tzo(tzo: i64) -> Tz {
        Tz { off: -tzo.clamp(-14 * 60, 14 * 60) * 60 }
    }
    pub fn local(&self, t: i64) -> chrono::NaiveDateTime {
        chrono::DateTime::from_timestamp(t + self.off, 0).unwrap_or_default().naive_utc()
    }
    pub fn to_utc(&self, n: chrono::NaiveDateTime) -> i64 {
        n.and_utc().timestamp() - self.off
    }
    pub fn day_start(&self, t: i64) -> i64 {
        self.to_utc(self.local(t).date().and_hms_opt(0, 0, 0).unwrap())
    }
    pub fn next_day(&self, t: i64) -> i64 {
        self.day_start(t) + 86400
    }
    pub fn next_hour(&self, t: i64) -> i64 {
        let l = t + self.off;
        (l.div_euclid(3600) + 1) * 3600 - self.off
    }
    pub fn date_key(&self, t: i64) -> String {
        self.local(t).format("%Y-%m-%d").to_string()
    }
    pub fn bucket_start(&self, t: i64, bucket: &str) -> i64 {
        use chrono::Datelike;
        let d = self.local(t).date();
        let d = match bucket {
            "week" => d - chrono::Duration::days(d.weekday().num_days_from_monday() as i64),
            "month" => d.with_day(1).unwrap(),
            _ => d,
        };
        self.to_utc(d.and_hms_opt(0, 0, 0).unwrap())
    }
    pub fn next_bucket(&self, t: i64, bucket: &str) -> i64 {
        use chrono::Datelike;
        let s = self.bucket_start(t, bucket);
        let d = self.local(s).date();
        let n = match bucket {
            "week" => d + chrono::Duration::days(7),
            "month" => {
                if d.month() == 12 {
                    chrono::NaiveDate::from_ymd_opt(d.year() + 1, 1, 1).unwrap()
                } else {
                    chrono::NaiveDate::from_ymd_opt(d.year(), d.month() + 1, 1).unwrap()
                }
            }
            _ => d + chrono::Duration::days(1),
        };
        self.to_utc(n.and_hms_opt(0, 0, 0).unwrap())
    }
    pub fn weekday(&self, t: i64) -> usize {
        use chrono::Datelike;
        self.local(t).weekday().num_days_from_monday() as usize
    }
    pub fn hour(&self, t: i64) -> usize {
        use chrono::Timelike;
        self.local(t).hour() as usize
    }
}

/// Per-member seconds per title: `max(system total, sessions)`.
pub fn member_title_secs(sessions: &[Session], totals: &[Total]) -> BTreeMap<(String, String, String), (i64, i64)> {
    // (device, uid, title) -> (session secs, system secs)
    let mut m: BTreeMap<(String, String, String), (i64, i64)> = BTreeMap::new();
    for s in sessions {
        m.entry((s.device.clone(), s.uid.clone(), s.title.clone())).or_default().0 += s.secs;
    }
    for t in totals {
        let e = m.entry((t.device.clone(), t.uid.clone(), t.title.clone())).or_default();
        e.1 = e.1.max(t.playtime_s);
    }
    m
}
