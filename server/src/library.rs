//! Global game library (DESIGN 9.3): scraped metadata from titledb, console reports (NACP
//! name/publisher/icon), admin overrides, and the media cache served at `/media/`.

use crate::accounts::Clock;
use crate::app::{jerr, json};
use crate::config::Config;
use crate::store::{valid_title, write_atomic};
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub const MAX_ICON: usize = 256 * 1024;
const MAX_MEDIA: usize = 4 << 20;
const MEDIA_RETRY_SECS: i64 = 3600;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Scraped {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub developer: String,
    /// YYYYMMDD, 0 = unknown
    #[serde(default)]
    pub release: u32,
    #[serde(default)]
    pub intro: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: Vec<String>,
    #[serde(default)]
    pub players: u32,
    #[serde(default)]
    pub icon_url: String,
    #[serde(default)]
    pub banner_url: String,
    #[serde(default)]
    pub screenshots: Vec<String>,
}

impl Scraped {
    /// Fills empty fields from `o` (earlier regions win).
    fn fill(&mut self, o: &Scraped) {
        fn s(a: &mut String, b: &str) {
            if a.is_empty() {
                *a = b.to_string();
            }
        }
        s(&mut self.name, &o.name);
        s(&mut self.publisher, &o.publisher);
        s(&mut self.developer, &o.developer);
        s(&mut self.intro, &o.intro);
        s(&mut self.description, &o.description);
        s(&mut self.icon_url, &o.icon_url);
        s(&mut self.banner_url, &o.banner_url);
        if self.release == 0 {
            self.release = o.release;
        }
        if self.players == 0 {
            self.players = o.players;
        }
        if self.category.is_empty() {
            self.category = o.category.clone();
        }
        if self.screenshots.is_empty() {
            self.screenshots = o.screenshots.clone();
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ConsoleInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub icon: bool,
    #[serde(default)]
    pub updated: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scraped: Option<Scraped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console: Option<ConsoleInfo>,
    /// admin override: only non-empty fields count
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<Scraped>,
    #[serde(default)]
    pub scraped_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct LibFile {
    #[serde(default)]
    titles: BTreeMap<String, Entry>,
    #[serde(default)]
    etags: BTreeMap<String, String>,
}

#[derive(Serialize, Clone, Default)]
pub struct RefreshStatus {
    pub state: String,
    pub started: i64,
    pub finished: i64,
    pub error: String,
    pub regions: Vec<serde_json::Value>,
    pub matched: usize,
    pub wanted: usize,
}

pub struct Library {
    dir: PathBuf,
    clock: Clock,
    base_url: String,
    regions: Mutex<String>,
    file: Mutex<LibFile>,
    status: Mutex<RefreshStatus>,
    /// media key -> time of the last failed fetch
    failed: Mutex<HashMap<String, i64>>,
    /// last re-parse because of new titles
    last_reparse: Mutex<i64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Base titles only: 16 hex ending in `000`.
pub fn is_base_title(t: &str) -> bool {
    valid_title(t) && t.ends_with("000")
}

impl Library {
    pub fn open(cfg: &Config, clock: Clock) -> Library {
        let dir = cfg.data.join("library");
        let _ = fs::create_dir_all(dir.join("media"));
        let file: LibFile = fs::read(dir.join("titles.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Library {
            dir,
            clock,
            base_url: cfg.titledb_url.clone(),
            regions: Mutex::new(cfg.titledb.clone()),
            file: Mutex::new(file),
            status: Mutex::new(RefreshStatus { state: "idle".into(), ..Default::default() }),
            failed: Mutex::new(HashMap::new()),
            last_reparse: Mutex::new(0),
        }
    }

    fn save(&self, f: &LibFile) {
        if let Err(e) = write_atomic(&self.dir.join("titles.json"), &serde_json::to_vec(f).unwrap()) {
            tracing::error!("library titles.json: {e}");
        }
    }

    pub fn set_regions(&self, r: &str) {
        *lock(&self.regions) = r.to_string();
    }

    pub fn regions(&self) -> Vec<String> {
        let r = lock(&self.regions).clone();
        if r.trim().eq_ignore_ascii_case("off") {
            return vec![];
        }
        r.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 8 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')).collect()
    }

    pub fn status(&self) -> RefreshStatus {
        let mut s = lock(&self.status).clone();
        s.matched = lock(&self.file).titles.values().filter(|e| e.scraped.is_some()).count();
        s
    }

    pub fn console_titles(&self) -> Vec<String> {
        lock(&self.file).titles.iter().filter(|(_, e)| e.console.is_some()).map(|(k, _)| k.clone()).collect()
    }

    pub fn known(&self) -> BTreeSet<String> {
        lock(&self.file).titles.keys().cloned().collect()
    }

    // ---------------- console reports ----------------

    pub fn console_report(&self, title: &str, name: Option<&str>, publisher: Option<&str>, version: Option<&str>) {
        if !valid_title(title) {
            return;
        }
        let mut f = lock(&self.file);
        let e = f.titles.entry(title.to_string()).or_default();
        let c = e.console.get_or_insert_with(Default::default);
        let mut changed = false;
        for (dst, src) in [(&mut c.name, name), (&mut c.publisher, publisher), (&mut c.version, version)] {
            if let Some(v) = src.map(str::trim).filter(|v| !v.is_empty()) {
                if dst != v {
                    *dst = v.chars().take(200).collect();
                    changed = true;
                }
            }
        }
        if changed {
            c.updated = self.clock.now();
            self.save(&f);
        }
    }

    pub fn set_console_icon(&self, title: &str, jpeg: &[u8]) -> Result<(), String> {
        if !valid_title(title) {
            return Err("invalid title".into());
        }
        if jpeg.len() < 4 || jpeg.len() > MAX_ICON || jpeg[0..3] != [0xFF, 0xD8, 0xFF] {
            return Err("icon must be a JPEG of at most 256 KiB".into());
        }
        let d = self.dir.join("media").join(title);
        fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        write_atomic(&d.join("console-icon.jpg"), jpeg).map_err(|e| e.to_string())?;
        let mut f = lock(&self.file);
        let e = f.titles.entry(title.to_string()).or_default();
        let c = e.console.get_or_insert_with(Default::default);
        c.icon = true;
        c.updated = self.clock.now();
        self.save(&f);
        drop(f);
        lock(&self.failed).retain(|k, _| !k.starts_with(title));
        Ok(())
    }

    /// Titles of `list` without any icon (no console icon, no titledb icon URL).
    pub fn missing_icons(&self, list: &[String]) -> Vec<String> {
        let f = lock(&self.file);
        list.iter()
            .filter(|t| valid_title(t))
            .filter(|t| match f.titles.get(t.as_str()) {
                None => true,
                Some(e) => !e.console.as_ref().is_some_and(|c| c.icon) && e.scraped.as_ref().is_none_or(|s| s.icon_url.is_empty()),
            })
            .cloned()
            .collect()
    }

    pub fn set_override(&self, title: &str, o: Option<Scraped>) {
        let mut f = lock(&self.file);
        let e = f.titles.entry(title.to_string()).or_default();
        e.over = o;
        self.save(&f);
        drop(f);
        lock(&self.failed).retain(|k, _| !k.starts_with(title));
    }

    // ---------------- merged view ----------------

    /// Merged metadata. `fallback_name` = the tenant's own name for the title.
    pub fn info(&self, title: &str, fallback_name: &str) -> serde_json::Value {
        let f = lock(&self.file);
        let e = f.titles.get(title).cloned().unwrap_or_default();
        drop(f);
        merged(title, &e, fallback_name)
    }

    /// Merged metadata for many titles at once (one lock).
    pub fn infos(&self, titles: &[(String, String)]) -> HashMap<String, serde_json::Value> {
        let f = lock(&self.file);
        titles.iter().map(|(t, n)| (t.clone(), merged(t, f.titles.get(t).unwrap_or(&Entry::default()), n))).collect()
    }

    pub fn entry(&self, title: &str) -> Option<Entry> {
        lock(&self.file).titles.get(title).cloned()
    }

    // ---------------- titledb ----------------

    fn titledb_dir(&self) -> PathBuf {
        self.dir.join("titledb")
    }

    /// Re-parse without downloading when new titles appeared (at most every 10 min).
    pub fn needs_reparse(&self, wanted: &BTreeSet<String>) -> bool {
        if self.regions().is_empty() || lock(&self.status).state == "running" {
            return false;
        }
        let now = self.clock.now();
        let mut last = lock(&self.last_reparse);
        if now - *last < 600 {
            return false;
        }
        let f = lock(&self.file);
        let new = wanted.iter().any(|t| is_base_title(t) && f.titles.get(t).is_none_or(|e| e.scraped_at == 0));
        if new {
            *last = now;
        }
        new
    }

    /// Download changed region files (when `download`) and re-parse them for `wanted`.
    pub async fn refresh(self: Arc<Self>, wanted: BTreeSet<String>, download: bool) {
        let regions = self.regions();
        {
            let mut s = lock(&self.status);
            if s.state == "running" {
                return;
            }
            *s = RefreshStatus { state: "running".into(), started: self.clock.now(), wanted: wanted.len(), ..Default::default() };
        }
        let mut errors = vec![];
        let mut reg_status = vec![];
        if download && !regions.is_empty() {
            let _ = fs::create_dir_all(self.titledb_dir());
            match reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(20)).read_timeout(std::time::Duration::from_secs(120)).build() {
                Ok(client) => {
                    for r in &regions {
                        match self.download(&client, r).await {
                            Ok(changed) => reg_status.push(serde_json::json!({"region": r, "downloaded": changed})),
                            Err(e) => {
                                tracing::warn!("titledb {r}: {e}");
                                errors.push(format!("{r}: {e}"));
                                reg_status.push(serde_json::json!({"region": r, "error": e}));
                            }
                        }
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        let me = self.clone();
        let regions2 = regions.clone();
        let wanted2 = wanted.clone();
        let parsed = tokio::task::spawn_blocking(move || {
            let mut merged: BTreeMap<String, Scraped> = BTreeMap::new();
            let mut files = vec![];
            for r in &regions2 {
                let p = me.titledb_dir().join(format!("{r}.json"));
                let Ok(md) = fs::metadata(&p) else { continue };
                match parse_titledb(&p, &wanted2) {
                    Ok(m) => {
                        files.push((r.clone(), md.len(), m.len()));
                        for (t, s) in m {
                            match merged.get_mut(&t) {
                                Some(x) => x.fill(&s),
                                None => {
                                    merged.insert(t, s);
                                }
                            }
                        }
                    }
                    Err(e) => tracing::warn!("titledb parse {r}: {e}"),
                }
            }
            (merged, files)
        })
        .await;
        let now = self.clock.now();
        match parsed {
            Ok((merged, files)) => {
                let mut f = lock(&self.file);
                for t in wanted.iter().filter(|t| is_base_title(t)) {
                    let e = f.titles.entry(t.clone()).or_default();
                    if let Some(s) = merged.get(t) {
                        e.scraped = Some(s.clone());
                    }
                    e.scraped_at = now;
                }
                self.save(&f);
                drop(f);
                for (r, size, n) in files {
                    if let Some(x) = reg_status.iter_mut().find(|x| x["region"] == r) {
                        x["size"] = size.into();
                        x["matched"] = n.into();
                    } else {
                        reg_status.push(serde_json::json!({"region": r, "size": size, "matched": n}));
                    }
                }
            }
            Err(e) => errors.push(format!("parse task: {e}")),
        }
        let mut s = lock(&self.status);
        s.state = if errors.is_empty() { "ok".into() } else { "error".into() };
        s.error = errors.join("; ");
        s.finished = now;
        s.regions = reg_status;
    }

    /// Conditional GET into `titledb/<region>.json`. Ok(true) when the file changed.
    async fn download(&self, client: &reqwest::Client, region: &str) -> Result<bool, String> {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;
        let url = format!("{}/{}.json", self.base_url, region);
        let dest = self.titledb_dir().join(format!("{region}.json"));
        let etag = lock(&self.file).etags.get(region).cloned();
        let mut rq = client.get(&url);
        if let (Some(e), true) = (&etag, dest.exists()) {
            rq = rq.header("if-none-match", e);
        }
        let resp = rq.send().await.map_err(|e| e.to_string())?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(false);
        }
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let new_etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).map(String::from);
        let tmp = dest.with_extension("json.part");
        let mut file = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
        let mut stream = resp.bytes_stream();
        let mut n: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            n += chunk.len() as u64;
            if n > 1 << 30 {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err("file too big".into());
            }
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        file.sync_all().await.map_err(|e| e.to_string())?;
        drop(file);
        tokio::fs::rename(&tmp, &dest).await.map_err(|e| e.to_string())?;
        let mut f = lock(&self.file);
        match new_etag {
            Some(e) => f.etags.insert(region.to_string(), e),
            None => f.etags.remove(region),
        };
        self.save(&f);
        Ok(true)
    }

    // ---------------- media ----------------

    fn media_url(&self, title: &str, kind: &str) -> Option<String> {
        let f = lock(&self.file);
        let e = f.titles.get(title)?;
        let pick = |s: &Scraped| -> Option<String> {
            let u = match kind {
                "icon" => s.icon_url.clone(),
                "banner" => s.banner_url.clone(),
                k => {
                    let n: usize = k.strip_prefix("shot-")?.parse().ok()?;
                    s.screenshots.get(n).cloned().unwrap_or_default()
                }
            };
            if u.is_empty() { None } else { Some(u) }
        };
        e.over.as_ref().and_then(pick).or_else(|| e.scraped.as_ref().and_then(pick))
    }

    fn placeholder(&self, title: &str) -> Response {
        let name = self.info(title, "")["name"].as_str().unwrap_or("").to_string();
        let ch: String = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
        let hue = u64::from_str_radix(&title[..8.min(title.len())], 16).unwrap_or(0) % 360;
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 256 256'><defs><linearGradient id='g' x1='0' y1='0' x2='1' y2='1'><stop offset='0' stop-color='hsl({hue},45%,42%)'/><stop offset='1' stop-color='hsl({},45%,28%)'/></linearGradient></defs><rect width='256' height='256' fill='url(#g)'/><text x='128' y='128' dy='.35em' text-anchor='middle' font-family='system-ui,sans-serif' font-size='120' font-weight='600' fill='rgba(255,255,255,.9)'>{}</text></svg>",
            (hue + 40) % 360,
            xml_esc(&ch)
        );
        let mut r = Response::new(Body::from(svg));
        r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml"));
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=600"));
        r
    }
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&apos;")
}

fn merged(title: &str, e: &Entry, fallback_name: &str) -> serde_json::Value {
    let mut m = Scraped::default();
    if let Some(o) = &e.over {
        m.fill(o);
    }
    if let Some(c) = &e.console {
        if m.name.is_empty() {
            m.name = c.name.clone();
        }
        if m.publisher.is_empty() {
            m.publisher = c.publisher.clone();
        }
    }
    if let Some(s) = &e.scraped {
        m.fill(s);
    }
    if m.name.is_empty() {
        m.name = fallback_name.to_string();
    }
    let has_icon = e.console.as_ref().is_some_and(|c| c.icon) || !m.icon_url.is_empty();
    serde_json::json!({
        "title": title,
        "name": if m.name.is_empty() { title.to_uppercase() } else { m.name.clone() },
        "publisher": m.publisher, "developer": m.developer, "release": m.release,
        "intro": m.intro, "description": m.description, "category": m.category, "players": m.players,
        "icon": format!("/media/{title}/icon"),
        "has_icon": has_icon,
        "banner": if m.banner_url.is_empty() { serde_json::Value::Null } else { format!("/media/{title}/banner").into() },
        "screenshots": (0..m.screenshots.len().min(12)).map(|i| format!("/media/{title}/shot-{i}")).collect::<Vec<_>>(),
        "version": e.console.as_ref().map(|c| c.version.clone()).unwrap_or_default(),
        "scraped": e.scraped.is_some(),
        "console_name": e.console.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
        "override": e.over.is_some(),
    })
}

/// Raw titledb entry (unknown fields ignored, nulls allowed).
#[derive(Deserialize)]
struct RawEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    publisher: Option<String>,
    #[serde(default)]
    developer: Option<String>,
    #[serde(default, rename = "releaseDate")]
    release_date: Option<serde_json::Value>,
    #[serde(default)]
    intro: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<Vec<Option<String>>>,
    #[serde(default, rename = "numberOfPlayers")]
    players: Option<serde_json::Value>,
    #[serde(default, rename = "iconUrl")]
    icon_url: Option<String>,
    #[serde(default, rename = "bannerUrl")]
    banner_url: Option<String>,
    #[serde(default)]
    screenshots: Option<Vec<Option<String>>>,
    #[serde(default, rename = "isDemo")]
    is_demo: Option<bool>,
}

fn num(v: &Option<serde_json::Value>) -> u32 {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0).min(u32::MAX as u64) as u32,
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn cut(s: Option<String>, n: usize) -> String {
    let s = s.unwrap_or_default();
    let s = s.trim();
    if s.chars().count() > n { s.chars().take(n).collect() } else { s.to_string() }
}

impl RawEntry {
    fn into_scraped(self) -> Scraped {
        let opt_list = |v: Option<Vec<Option<String>>>| -> Vec<String> { v.unwrap_or_default().into_iter().flatten().filter(|s| !s.is_empty()).collect() };
        let url = |s: Option<String>| -> String { s.filter(|u| u.starts_with("https://")).unwrap_or_default() };
        Scraped {
            name: cut(self.name, 200),
            publisher: cut(self.publisher, 120),
            developer: cut(self.developer, 120),
            release: num(&self.release_date),
            intro: cut(self.intro, 300),
            description: cut(self.description, 4000),
            category: opt_list(self.category).into_iter().take(8).collect(),
            players: num(&self.players),
            icon_url: url(self.icon_url),
            banner_url: url(self.banner_url),
            screenshots: opt_list(self.screenshots).into_iter().filter(|u| u.starts_with("https://")).take(12).collect(),
        }
    }
}

/// Stream-parses a titledb region file, keeping entries whose `id` is in `wanted`
/// (base titles). Entries are visited one at a time; the file is never held in memory.
pub fn parse_titledb(path: &Path, wanted: &BTreeSet<String>) -> Result<BTreeMap<String, Scraped>, String> {
    use serde::de::{DeserializeSeed, MapAccess, Visitor};
    struct Seed<'a> {
        wanted: &'a BTreeSet<String>,
        out: &'a mut BTreeMap<String, Scraped>,
    }
    impl<'de> Visitor<'de> for Seed<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a titledb object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while let Some(_k) = map.next_key::<serde::de::IgnoredAny>()? {
                let v: Option<RawEntry> = map.next_value()?;
                let Some(v) = v else { continue };
                let Some(id) = v.id.as_ref().map(|s| s.to_lowercase()) else { continue };
                if !self.wanted.contains(&id) || !is_base_title(&id) || v.is_demo == Some(true) {
                    continue;
                }
                let s = v.into_scraped();
                match self.out.get_mut(&id) {
                    Some(x) => x.fill(&s),
                    None => {
                        self.out.insert(id, s);
                    }
                }
            }
            Ok(())
        }
    }
    impl<'de> DeserializeSeed<'de> for Seed<'_> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_map(self)
        }
    }
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::with_capacity(1 << 16, f));
    Seed { wanted, out: &mut out }.deserialize(&mut de).map_err(|e| e.to_string())?;
    Ok(out)
}

fn host_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_lowercase();
    if host.contains(':') || host.contains('@') {
        return false;
    }
    ["nintendo.net", "nintendo.com", "githubusercontent.com"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn image_resp(bytes: Vec<u8>, ctype: &str) -> Response {
    let mut r = Response::new(Body::from(bytes));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(ctype).unwrap_or(HeaderValue::from_static("image/jpeg")));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=604800"));
    r
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(b"\x89PNG") {
        Some("image/png")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `GET /media/<title>/<icon|banner|shot-N>`.
pub async fn media(lib: Arc<Library>, rest: String) -> Response {
    let mut it = rest.split('/');
    let (Some(title), Some(kind), None) = (it.next(), it.next(), it.next()) else { return jerr(StatusCode::NOT_FOUND, "not found") };
    let title = title.to_lowercase();
    let kind_ok = kind == "icon" || kind == "banner" || kind.strip_prefix("shot-").is_some_and(|n| n.parse::<u8>().is_ok_and(|n| n < 12));
    if !valid_title(&title) || !kind_ok {
        return jerr(StatusCode::NOT_FOUND, "not found");
    }
    let dir = lib.dir.join("media").join(&title);
    let cached = dir.join(format!("{kind}.img"));
    if let Ok(b) = fs::read(&cached) {
        if let Some(ct) = sniff(&b) {
            return image_resp(b, ct);
        }
    }
    let console_icon = dir.join("console-icon.jpg");
    if kind == "icon" {
        if let Ok(b) = fs::read(&console_icon) {
            return image_resp(b, "image/jpeg");
        }
    }
    let Some(url) = lib.media_url(&title, kind) else {
        return if kind == "icon" { lib.placeholder(&title) } else { jerr(StatusCode::NOT_FOUND, "no such image") };
    };
    let key = format!("{title}/{kind}");
    let now = lib.clock.now();
    if lock(&lib.failed).get(&key).is_some_and(|t| now - *t < MEDIA_RETRY_SECS) || !host_allowed(&url) {
        return if kind == "icon" { lib.placeholder(&title) } else { jerr(StatusCode::NOT_FOUND, "image unavailable") };
    }
    match fetch_image(&url).await {
        Ok((bytes, ct)) => {
            let _ = fs::create_dir_all(&dir);
            let _ = write_atomic(&cached, &bytes);
            image_resp(bytes, ct)
        }
        Err(e) => {
            tracing::warn!("media {key}: {e}");
            lock(&lib.failed).insert(key, now);
            if kind == "icon" { lib.placeholder(&title) } else { jerr(StatusCode::NOT_FOUND, "image unavailable") }
        }
    }
}

async fn fetch_image(url: &str) -> Result<(Vec<u8>, &'static str), String> {
    use futures_util::StreamExt;
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let mut out = Vec::new();
    let mut s = resp.bytes_stream();
    while let Some(c) = s.next().await {
        let c = c.map_err(|e| e.to_string())?;
        if out.len() + c.len() > MAX_MEDIA {
            return Err("image too big".into());
        }
        out.extend_from_slice(&c);
    }
    let ct = sniff(&out).ok_or("not an image")?;
    Ok((out, ct))
}

/// Admin view of the library state.
pub fn status_json(lib: &Library) -> Response {
    let s = lib.status();
    json(StatusCode::OK, serde_json::json!({"status": s, "regions": lib.regions(), "titles": lib.known().len()}))
}
