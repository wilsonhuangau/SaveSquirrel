//! NX2Apple WebDAV folder `/nx2apple/` (DESIGN 8.3).
//!
//! `<folder>/<TITLE ID>/save.dmsync` is generated from the NX2Apple group's head revision
//! (cache in `/data/nx2apple-cache/`). Reads (OPTIONS, PROPFIND, GET, HEAD) go through
//! `dav-server` and the read-only [`NxFs`]; writes (PUT, MOVE, DELETE, MKCOL), LOCK/UNLOCK and
//! PROPPATCH are handled here with exact status codes, like `/dav`. PUT/MOVE of a `save.dmsync`
//! is an *ingest* ([`ingest_dmsync`]), any other file name is a scratch file in
//! `/data/tmp/nx2apple/` that expires after one hour.

use crate::tenant::Tenant;
use crate::app::{UploadError, empty, stream_to_tmp, text};
use crate::archive::{META_LEN, SaveMeta, hex};
use crate::dav::{Entry, Md, ReadFile};
use crate::dmsync::{self, DmsyncError};
use crate::store::{Coalesce, Commit, CommitReq, Lease, Revision, Store, StoreError, is_hex, write_atomic};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use dav_server::davpath::DavPath;
use dav_server::fs::{DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream, OpenOptions, ReadDirMeta};
use futures_util::{FutureExt, stream};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

pub const SAVE_NAME: &str = "save.dmsync";
/// Device name of revisions created here.
pub const DEVICE: &str = "NX2Apple";
/// A head from [`DEVICE`] younger than this is replaced by the next upload.
pub const COALESCE_SECS: i64 = 15 * 60;
pub const SCRATCH_TTL: i64 = 3600;
const MAX_SCRATCH: usize = 64;
const LOCK_SECS: i64 = 3600;

fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `nx2apple.json`: remembered (MKCOL) folders per group. The old flat list format belongs to
/// no group and is dropped on load.
#[derive(Serialize, Deserialize, Default)]
struct FoldersFile {
    #[serde(default)]
    folders: BTreeMap<String, Vec<String>>,
}

pub const NOTICE_NAME: &str = "未启用-请在网页的连接页选择组.txt";
const NOTICE_TEXT: &str = "NX2Apple 目前没有启用。\n请在浏览器里打开 SaveSquirrel 网页 → 连接 → NX2Apple，选择一个互通组，然后再回到这里。\n";

/// Names Finder and other clients write at the root as housekeeping: kept as scratch files.
pub fn is_root_scratch(name: &str) -> bool {
    valid_name(name) && (name == ".DS_Store" || name.starts_with("._") || name.ends_with(".part") || name.ends_with(".tmp"))
}

pub struct Nx2Apple {
    store: Arc<Store>,
    scratch_dir: PathBuf,
    cache_dir: PathBuf,
    folders_file: PathBuf,
    folders: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// token -> (path, expires)
    locks: Mutex<HashMap<String, (String, i64)>>,
}

/// Folder key: a title id (any case) becomes upper case, other names stay as they are.
pub fn fkey(name: &str) -> String {
    if is_hex(&name.to_lowercase(), 16) { name.to_uppercase() } else { name.to_string() }
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 100 && n != "." && n != ".." && !n.chars().any(|c| c.is_control() || c == '\\' || c == '/')
}

fn mtime_of(m: &fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub enum Node {
    Root,
    Folder(String),
    Save { path: PathBuf, size: u64, rev: Revision },
    Scratch { path: PathBuf, size: u64, mtime: i64 },
}

impl Nx2Apple {
    pub fn new(store: Arc<Store>) -> Nx2Apple {
        let root = store.root().to_path_buf();
        let scratch_dir = root.join("tmp").join("nx2apple");
        let cache_dir = root.join("nx2apple-cache");
        let _ = fs::create_dir_all(&cache_dir);
        let folders_file = root.join("nx2apple.json");
        let raw = fs::read(&folders_file).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let folders: BTreeMap<String, BTreeSet<String>> = match raw.as_ref().and_then(|v| v.get("folders")) {
            Some(v) if v.is_object() => serde_json::from_value::<BTreeMap<String, Vec<String>>>(v.clone()).unwrap_or_default().into_iter().map(|(g, l)| (g, l.into_iter().collect())).collect(),
            Some(_) => {
                // old flat list: no group, drop it
                let data = serde_json::to_vec_pretty(&FoldersFile::default()).unwrap_or_default();
                let _ = write_atomic(&folders_file, &data);
                BTreeMap::new()
            }
            None => BTreeMap::new(),
        };
        Nx2Apple { store, scratch_dir, cache_dir, folders_file, folders: Mutex::new(folders), locks: Mutex::new(HashMap::new()) }
    }

    pub fn group(&self) -> Option<String> {
        let g = self.store.nx2apple_group()?;
        self.store.profile(&g).map(|p| p.id)
    }

    // ---------------- folders ----------------

    pub fn add_folder(&self, group: &str, name: &str) -> std::io::Result<()> {
        let mut f = lk(&self.folders);
        f.entry(group.to_string()).or_default().insert(fkey(name));
        let data = serde_json::to_vec_pretty(&FoldersFile { folders: f.iter().map(|(g, l)| (g.clone(), l.iter().cloned().collect())).collect() }).unwrap_or_default();
        write_atomic(&self.folders_file, &data)
    }

    fn head_titles(&self, group: &str) -> Vec<(String, i64)> {
        self.store.list_heads(Some(group)).into_iter().map(|h| (h.title.to_uppercase(), h.saved_at)).collect()
    }

    /// Folders of the root listing: (name, mtime).
    pub fn folders(&self, group: &str) -> Vec<(String, i64)> {
        let mut m: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
        for (t, at) in self.head_titles(group) {
            m.insert(t, at);
        }
        let now = self.store.now();
        if let Some(set) = lk(&self.folders).get(group) {
            for f in set {
                m.entry(f.clone()).or_insert(now);
            }
        }
        m.into_iter().collect()
    }

    pub fn folder_exists(&self, group: &str, name: &str) -> bool {
        let k = fkey(name);
        if lk(&self.folders).get(group).is_some_and(|s| s.contains(&k)) {
            return true;
        }
        is_hex(&k.to_lowercase(), 16) && self.store.read_index(group, &k.to_lowercase()).ok().flatten().is_some_and(|ix| ix.head().is_some())
    }

    // ---------------- scratch files ----------------

    fn scratch_path(&self, folder: &str, name: &str) -> PathBuf {
        let fh = hex(&Sha256::digest(fkey(folder).as_bytes()))[..16].to_string();
        self.scratch_dir.join(format!("{fh}.{}", hex(name.as_bytes())))
    }

    fn scratch_prefix(&self, folder: &str) -> String {
        format!("{}.", &hex(&Sha256::digest(fkey(folder).as_bytes()))[..16])
    }

    fn expired(&self, m: &fs::Metadata) -> bool {
        self.store.now() - mtime_of(m) > SCRATCH_TTL
    }

    /// Scratch files of a folder: (name, size, mtime). Expired ones are removed on the way.
    pub fn scratch_list(&self, folder: &str) -> Vec<(String, u64, i64)> {
        let prefix = self.scratch_prefix(folder);
        let mut out = vec![];
        let Ok(rd) = fs::read_dir(&self.scratch_dir) else { return out };
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            let Some(h) = fname.strip_prefix(&prefix) else { continue };
            let Ok(md) = e.metadata() else { continue };
            if self.expired(&md) {
                let _ = fs::remove_file(e.path());
                continue;
            }
            let Some(name) = unhex(h).and_then(|b| String::from_utf8(b).ok()) else { continue };
            out.push((name, md.len(), mtime_of(&md)));
        }
        out.sort();
        out
    }

    pub fn scratch_get(&self, folder: &str, name: &str) -> Option<(PathBuf, u64, i64)> {
        let p = self.scratch_path(folder, name);
        let md = fs::metadata(&p).ok()?;
        if self.expired(&md) {
            let _ = fs::remove_file(&p);
            return None;
        }
        Some((p, md.len(), mtime_of(&md)))
    }

    /// Stores `tmp` as a scratch file (moves it). Ok(true) = an old one was replaced.
    pub fn scratch_put(&self, folder: &str, name: &str, tmp: &Path) -> Result<bool, StatusCode> {
        let existed = self.scratch_get(folder, name).is_some();
        if !existed {
            let n = fs::read_dir(&self.scratch_dir).map(|r| r.flatten().filter(|e| !self.expired_entry(e)).count()).unwrap_or(0);
            if n >= MAX_SCRATCH {
                return Err(StatusCode::INSUFFICIENT_STORAGE);
            }
        }
        let _ = fs::create_dir_all(&self.scratch_dir);
        fs::rename(tmp, self.scratch_path(folder, name)).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(existed)
    }

    fn expired_entry(&self, e: &fs::DirEntry) -> bool {
        match e.metadata() {
            Ok(m) if self.expired(&m) => {
                let _ = fs::remove_file(e.path());
                true
            }
            _ => false,
        }
    }

    pub fn scratch_remove(&self, folder: &str, name: &str) -> bool {
        fs::remove_file(self.scratch_path(folder, name)).is_ok()
    }

    // ---------------- generated save.dmsync ----------------

    /// Generated file of the group head of `title` (lower case hex), created on demand.
    /// `None` when the group has no head for it.
    pub fn cached_save(&self, group: &str, title: &str) -> Option<(PathBuf, u64, Revision)> {
        for _ in 0..3 {
            let ix = self.store.read_index(group, title).ok()??;
            let head = ix.head()?.clone();
            let prefix = format!("{group}.{}.", title.to_uppercase());
            let path = self.cache_dir.join(format!("{prefix}{}.{}.dmsync", head.rev, head.content));
            if let Some(size) = valid_cache(&path) {
                return Some((path, size, head));
            }
            let tmp = self.cache_dir.join(format!(".tmp-{}", self.store.tmp_path("c").file_name()?.to_string_lossy()));
            let tid = u64::from_str_radix(title, 16).ok()?;
            let blob = self.store.blob_path(group, title, head.rev);
            match dmsync::encode_zip_file(&blob, tid, head.saved_at, &tmp) {
                Ok(()) => {}
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    tracing::warn!("nx2apple: cannot encode {group}/{title} r{}: {e}", head.rev);
                    continue; // the head may have moved on meanwhile
                }
            }
            if fs::rename(&tmp, &path).is_err() {
                let _ = fs::remove_file(&tmp);
                continue;
            }
            // invalidate: older versions of this save
            if let Ok(rd) = fs::read_dir(&self.cache_dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.starts_with(&prefix) && e.path() != path {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
            let size = valid_cache(&path)?;
            return Some((path, size, head));
        }
        None
    }

    /// Resolves a path (decoded components below `/nx2apple`).
    pub fn resolve(&self, group: &str, c: &[String]) -> Option<Node> {
        match c {
            [] => Some(Node::Root),
            [f] if is_root_scratch(f) => self.scratch_get("", f).map(|(path, size, mtime)| Node::Scratch { path, size, mtime }),
            [f] => self.folder_exists(group, f).then(|| Node::Folder(fkey(f))),
            [f, file] => {
                if !self.folder_exists(group, f) {
                    return None;
                }
                let key = fkey(f);
                if file == SAVE_NAME {
                    if !is_hex(&key.to_lowercase(), 16) {
                        return None;
                    }
                    if let Some((path, size, rev)) = self.cached_save(group, &key.to_lowercase()) {
                        return Some(Node::Save { path, size, rev });
                    }
                    // empty placeholder of a Finder copy in progress
                    return self.scratch_get(&key, SAVE_NAME).map(|(path, size, mtime)| Node::Scratch { path, size, mtime });
                }
                self.scratch_get(&key, file).map(|(path, size, mtime)| Node::Scratch { path, size, mtime })
            }
            _ => None,
        }
    }

    /// Node of a path whether or not NX2Apple is on. Off: a root with one explanation file.
    pub fn node(&self, c: &[String]) -> Option<Node> {
        match self.group() {
            Some(g) => self.resolve(&g, c),
            None => match c {
                [] => Some(Node::Root),
                [f] if f == NOTICE_NAME => {
                    let path = self.cache_dir.join("notice.txt");
                    if fs::read(&path).ok().as_deref() != Some(NOTICE_TEXT.as_bytes()) {
                        write_atomic(&path, NOTICE_TEXT.as_bytes()).ok()?;
                    }
                    Some(Node::Scratch { path, size: NOTICE_TEXT.len() as u64, mtime: self.store.now() })
                }
                _ => None,
            },
        }
    }

    // ---------------- maintenance ----------------

    /// Removes expired scratch files, stale cache files and leftovers of interrupted generations.
    pub fn maintenance(&self) {
        if let Ok(rd) = fs::read_dir(&self.scratch_dir) {
            for e in rd.flatten() {
                self.expired_entry(&e);
            }
        }
        let group = self.group();
        let Ok(rd) = fs::read_dir(&self.cache_dir) else { return };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let keep = if n.starts_with(".tmp-") {
                e.metadata().map(|m| self.store.now() - mtime_of(&m) < 3600).unwrap_or(false)
            } else {
                // <group>.<TID>.<rev>.<content>.dmsync must match the current head
                let p: Vec<&str> = n.split('.').collect();
                match (p.as_slice(), &group) {
                    ([g, t, r, c, "dmsync"], Some(cur)) if g == cur => self
                        .store
                        .read_index(g, &t.to_lowercase())
                        .ok()
                        .flatten()
                        .and_then(|ix| ix.head().cloned())
                        .is_some_and(|h| h.rev.to_string() == *r && h.content == *c),
                    _ => false,
                }
            };
            if !keep {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    // ---------------- locks (fake: nothing is enforced) ----------------

    fn lock_new(&self, path: &str, secs: i64, reuse: Option<&str>) -> String {
        let now = self.store.now();
        let mut m = lk(&self.locks);
        m.retain(|_, v| v.1 > now);
        let token = match reuse {
            Some(t) if m.contains_key(t) => t.to_string(),
            _ => {
                let h = format!("{}{}{}{}", crate::store::rand_hex8(), crate::store::rand_hex8(), crate::store::rand_hex8(), crate::store::rand_hex8());
                format!("opaquelocktoken:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
            }
        };
        m.insert(token.clone(), (path.to_string(), now + secs));
        token
    }

    fn unlock(&self, token: &str) {
        lk(&self.locks).remove(token);
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() & 1 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// A cache file counts only when it is complete (ends with the end marker).
fn valid_cache(path: &Path) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < (dmsync::HEADER_LEN + dmsync::END.len()) as u64 {
        return None;
    }
    f.seek(SeekFrom::Start(len - dmsync::END.len() as u64)).ok()?;
    let mut b = [0u8; 8];
    f.read_exact(&mut b).ok()?;
    (&b == dmsync::END).then_some(len)
}

// ---------------- ingest ----------------

pub struct IngestOpts<'a> {
    pub group: &'a str,
    /// lower case hex
    pub title: &'a str,
    pub device: &'a str,
    /// note = `"<note_prefix> (<header device>)"`
    pub note_prefix: &'a str,
    pub coalesce: bool,
    /// skip the Switch lease check
    pub ignore_lease: bool,
}

#[derive(Debug)]
pub enum IngestError {
    Dmsync(DmsyncError),
    TitleMismatch(String),
    NoGroup,
    Locked(Lease),
    Store(StoreError),
}

impl IngestError {
    pub fn status(&self) -> StatusCode {
        match self {
            IngestError::Dmsync(DmsyncError::Invalid(_)) | IngestError::TitleMismatch(_) => StatusCode::BAD_REQUEST,
            IngestError::Dmsync(DmsyncError::TooLarge) => StatusCode::PAYLOAD_TOO_LARGE,
            IngestError::Dmsync(DmsyncError::NoAccountSave) => StatusCode::UNPROCESSABLE_ENTITY,
            IngestError::Dmsync(DmsyncError::Io(_)) => StatusCode::INTERNAL_SERVER_ERROR,
            IngestError::NoGroup => StatusCode::NOT_FOUND,
            IngestError::Locked(_) => StatusCode::LOCKED,
            IngestError::Store(StoreError::NotFound(_)) => StatusCode::NOT_FOUND,
            IngestError::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
    pub fn message(&self) -> String {
        match self {
            IngestError::Dmsync(e) => e.to_string(),
            IngestError::TitleMismatch(t) => format!("save.dmsync is for title {t}, not this one"),
            IngestError::NoGroup => "group not found".into(),
            IngestError::Locked(l) => format!("locked by {}", l.device),
            IngestError::Store(_) => "internal error".into(),
        }
    }
}

/// Decodes the `save.dmsync` at `path` and stores it as the new head of `group/title`
/// (force semantics). Identical content gives `Commit::Unchanged`.
pub fn ingest_dmsync(store: &Store, path: &Path, o: &IngestOpts) -> Result<Commit, IngestError> {
    let f = fs::File::open(path).map_err(|e| IngestError::Dmsync(DmsyncError::Io(e.to_string())))?;
    let ds = dmsync::decode_reader(f, store.max_bytes).map_err(IngestError::Dmsync)?;
    if !ds.header.title.eq_ignore_ascii_case(o.title) {
        return Err(IngestError::TitleMismatch(ds.header.title.clone()));
    }
    if store.profile(o.group).is_none() {
        return Err(IngestError::NoGroup);
    }
    if !o.ignore_lease {
        if let Some(l) = store.lease(o.group, o.title) {
            return Err(IngestError::Locked(l));
        }
    }
    if ds.device_entries() > 0 {
        tracing::info!("save.dmsync for {}: dropped {} save_device entries", o.title, ds.device_entries());
    }
    let tid = ds.title_id();
    let meta: Vec<u8> = store.head_meta_bytes(o.group, o.title).filter(|b| SaveMeta::parse(b).is_some()).unwrap_or_else(|| dmsync::fresh_meta(tid).to_vec());
    debug_assert!(meta.len() >= META_LEN);
    let uid = SaveMeta::parse(&meta).map(|m| m.uid_hex()).unwrap_or_default();
    let tmp = store.tmp_path("dm");
    let res = (|| {
        let info = ds.to_zip_file(&tmp, Some(&meta)).map_err(IngestError::Dmsync)?;
        let note_dev: String = ds.header.device.chars().filter(|c| !c.is_control()).collect();
        store
            .commit(
                &CommitReq {
                    profile: o.group.into(),
                    title: o.title.into(),
                    zip_sha: info.zip_sha,
                    content: info.content,
                    size: info.size,
                    base_rev: 0,
                    force: true,
                    device: o.device.into(),
                    uid,
                    saved_at: Some(ds.header.saved).filter(|t| *t > 0),
                    note: format!("{} ({})", o.note_prefix, note_dev),
                    coalesce: o.coalesce.then(|| Coalesce { device: DEVICE.into(), window_secs: COALESCE_SECS }),
                },
                &tmp,
            )
            .map_err(IngestError::Store)
    })();
    let _ = fs::remove_file(&tmp);
    res
}

// ---------------- read-only filesystem for dav-server ----------------

#[derive(Clone)]
pub struct NxFs {
    nx: Arc<Nx2Apple>,
}

impl NxFs {
    pub fn new(nx: Arc<Nx2Apple>) -> NxFs {
        NxFs { nx }
    }
}

fn components(path: &DavPath) -> FsResult<Vec<String>> {
    let s = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::NotFound)?;
    Ok(s.split('/').filter(|c| !c.is_empty()).map(String::from).collect())
}

fn node_md(n: &Node, now: i64) -> Md {
    match n {
        Node::Root => Md { len: 0, mtime: now, dir: true, etag: None },
        Node::Folder(_) => Md { len: 0, mtime: now, dir: true, etag: None },
        Node::Save { size, rev, .. } => Md { len: *size, mtime: rev.saved_at, dir: false, etag: Some(rev.content.clone()) },
        Node::Scratch { size, mtime, .. } => Md { len: *size, mtime: *mtime, dir: false, etag: None },
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> FsResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| FsError::GeneralFailure)
}

impl DavFileSystem for NxFs {
    fn open<'a>(&'a self, path: &'a DavPath, options: OpenOptions) -> FsFuture<'a, Box<dyn DavFile>> {
        async move {
            if options.write || options.append || options.create || options.create_new || options.truncate {
                return Err(FsError::Forbidden);
            }
            let c = components(path)?;
            let nx = self.nx.clone();
            let n = blocking(move || nx.node(&c)).await?.ok_or(FsError::NotFound)?;
            let now = self.nx.store.now();
            let md = node_md(&n, now);
            match n {
                Node::Save { path, .. } | Node::Scratch { path, .. } => {
                    let f = tokio::fs::File::open(&path).await.map_err(|_| FsError::NotFound)?;
                    Ok(Box::new(ReadFile { f, md }) as Box<dyn DavFile>)
                }
                _ => Err(FsError::Forbidden),
            }
        }
        .boxed()
    }

    fn read_dir<'a>(&'a self, path: &'a DavPath, _meta: ReadDirMeta) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        async move {
            let c = components(path)?;
            let nx = self.nx.clone();
            let now = nx.store.now();
            let list = blocking(move || -> Option<Vec<(String, Md)>> {
                let n = nx.node(&c)?;
                let mut out = vec![];
                match n {
                    Node::Root => match nx.group() {
                        Some(g) => {
                            for (name, mtime) in nx.folders(&g) {
                                out.push((name, Md { len: 0, mtime, dir: true, etag: None }));
                            }
                            for (name, size, mtime) in nx.scratch_list("") {
                                out.push((name, Md { len: size, mtime, dir: false, etag: None }));
                            }
                        }
                        None => {
                            if let Some(n) = nx.node(&[NOTICE_NAME.to_string()]) {
                                out.push((NOTICE_NAME.to_string(), node_md(&n, now)));
                            }
                        }
                    },
                    Node::Folder(f) => {
                        let g = nx.group()?;
                        let mut has_save = false;
                        if is_hex(&f.to_lowercase(), 16) {
                            if let Some((path, size, rev)) = nx.cached_save(&g, &f.to_lowercase()) {
                                out.push((SAVE_NAME.to_string(), node_md(&Node::Save { path, size, rev }, now)));
                                has_save = true;
                            }
                        }
                        for (name, size, mtime) in nx.scratch_list(&f) {
                            if has_save && name == SAVE_NAME {
                                continue;
                            }
                            out.push((name, Md { len: size, mtime, dir: false, etag: None }));
                        }
                    }
                    _ => return None,
                }
                Some(out)
            })
            .await?
            .ok_or(FsError::NotFound)?;
            let v: Vec<Box<dyn DavDirEntry>> = list.into_iter().map(|(name, md)| Box::new(Entry { name, md }) as Box<dyn DavDirEntry>).collect();
            Ok(Box::pin(stream::iter(v.into_iter().map(Ok))) as FsStream<Box<dyn DavDirEntry>>)
        }
        .boxed()
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        async move {
            let c = components(path)?;
            let nx = self.nx.clone();
            let n = blocking(move || nx.node(&c)).await?.ok_or(FsError::NotFound)?;
            Ok(Box::new(node_md(&n, self.nx.store.now())) as Box<dyn DavMetaData>)
        }
        .boxed()
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.metadata(path)
    }
}

// ---------------- request handling ----------------

fn segments_of(path: &str) -> Option<Vec<String>> {
    let rest = path.strip_prefix("/nx2apple")?;
    let mut out = vec![];
    for s in rest.split('/').filter(|s| !s.is_empty()) {
        let d = percent_decode_str(s).decode_utf8().ok()?.to_string();
        if d == "." || d == ".." || d.contains('/') || d.contains('\0') {
            return None;
        }
        out.push(d);
    }
    Some(out)
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_resp(code: StatusCode, body: String) -> Response {
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = code;
    r.headers_mut().insert(header::CONTENT_TYPE, "application/xml; charset=utf-8".parse().unwrap());
    r
}

fn internal(msg: &str) -> Response {
    tracing::error!("nx2apple internal: {msg}");
    text(StatusCode::INTERNAL_SERVER_ERROR, "internal error\n")
}

const ALLOW: &str = "OPTIONS, GET, HEAD, PROPFIND, PUT, DELETE, MKCOL, MOVE, LOCK, UNLOCK, PROPPATCH";

pub async fn handle(st: Arc<Tenant>, req: Request) -> Response {
    let nx = st.nx2apple.clone();
    let Some(segs) = segments_of(req.uri().path()) else { return text(StatusCode::BAD_REQUEST, "bad path\n") };
    let m = req.method().clone();
    let Some(group) = nx.group() else {
        // off: read-only root with one explanation file; writes 403, anything else 404
        return match m.as_str() {
            "OPTIONS" | "PROPFIND" | "GET" | "HEAD" => {
                let resp = st.nx_dav.handle(req).await;
                let (mut parts, body) = resp.into_parts();
                if m == Method::OPTIONS {
                    parts.headers.insert(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND".parse().unwrap());
                }
                Response::from_parts(parts, Body::new(body))
            }
            "PUT" | "MOVE" | "DELETE" | "MKCOL" | "LOCK" | "UNLOCK" | "PROPPATCH" | "COPY" => text(StatusCode::FORBIDDEN, "NX2Apple is off (read-only)\n"),
            _ => text(StatusCode::NOT_FOUND, "not found\n"),
        };
    };
    match m.as_str() {
        "OPTIONS" | "PROPFIND" | "GET" | "HEAD" => {
            let resp = st.nx_dav.handle(req).await;
            let (mut parts, body) = resp.into_parts();
            if m == Method::OPTIONS {
                parts.headers.insert(header::ALLOW, ALLOW.parse().unwrap());
            }
            Response::from_parts(parts, Body::new(body))
        }
        "PUT" => put(st, req, group, segs).await,
        "MOVE" => mv(st, req, group, segs).await,
        "DELETE" => delete(&nx, &group, segs),
        "MKCOL" => mkcol(&nx, &group, req, segs),
        "LOCK" => lock(&nx, &group, req, segs).await,
        "UNLOCK" => {
            if let Some(t) = req.headers().get("lock-token").and_then(|v| v.to_str().ok()) {
                nx.unlock(t.trim().trim_start_matches('<').trim_end_matches('>'));
            }
            empty(StatusCode::NO_CONTENT)
        }
        "PROPPATCH" => proppatch(req, segs).await,
        "COPY" => text(StatusCode::FORBIDDEN, "not allowed in the NX2Apple view\n"),
        _ => text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n"),
    }
}

fn mkcol(nx: &Nx2Apple, group: &str, req: Request, segs: Vec<String>) -> Response {
    if req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).is_some_and(|v| v != "0") {
        return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, "MKCOL body not supported\n");
    }
    match segs.as_slice() {
        [] => text(StatusCode::METHOD_NOT_ALLOWED, "exists\n"),
        [name] => {
            if !valid_name(name) {
                return text(StatusCode::BAD_REQUEST, "bad folder name\n");
            }
            if nx.folder_exists(group, name) {
                return text(StatusCode::METHOD_NOT_ALLOWED, "exists\n");
            }
            match nx.add_folder(group, name) {
                Ok(()) => empty(StatusCode::CREATED),
                Err(e) => internal(&e.to_string()),
            }
        }
        _ => text(StatusCode::FORBIDDEN, "cannot create folders inside a folder\n"),
    }
}

fn delete(nx: &Nx2Apple, group: &str, segs: Vec<String>) -> Response {
    match segs.as_slice() {
        [f] if is_root_scratch(f) => {
            nx.scratch_remove("", f);
            empty(StatusCode::NO_CONTENT)
        }
        [f, file] => {
            if !nx.folder_exists(group, f) {
                return text(StatusCode::NOT_FOUND, "not found\n");
            }
            if file == SAVE_NAME {
                // only the empty placeholder of an unfinished Finder copy
                if nx.scratch_remove(&fkey(f), SAVE_NAME) {
                    return empty(StatusCode::NO_CONTENT);
                }
                return text(StatusCode::FORBIDDEN, "save.dmsync cannot be deleted\n");
            }
            if nx.scratch_remove(&fkey(f), file) { empty(StatusCode::NO_CONTENT) } else { text(StatusCode::NOT_FOUND, "not found\n") }
        }
        [f] if !nx.folder_exists(group, f) => text(StatusCode::NOT_FOUND, "not found\n"),
        _ => text(StatusCode::FORBIDDEN, "folders cannot be deleted\n"),
    }
}

/// Maps an ingest result to the HTTP answer and logs it.
fn ingest_response(st: &Tenant, group: &str, title: &str, r: Result<Commit, IngestError>) -> Response {
    match r {
        Ok(c) => {
            let rev = c.rev();
            if !c.unchanged() {
                let detail = match &c {
                    Commit::Replaced(_, old) => format!("{} (replaced r{old})", rev.note),
                    _ => rev.note.clone(),
                };
                st.store.log("nx2apple_upload", DEVICE, group, title, Some(rev.rev), &detail);
            }
            let mut resp = empty(StatusCode::CREATED);
            if let Ok(v) = format!("\"{}\"", rev.content).parse() {
                resp.headers_mut().insert(header::ETAG, v);
            }
            resp
        }
        Err(e) => {
            if let IngestError::Locked(l) = &e {
                st.store.log("refused", DEVICE, group, title, None, &format!("423 locked by {}", l.device));
            }
            text(e.status(), &format!("{}\n", e.message()))
        }
    }
}

async fn run_ingest(st: Arc<Tenant>, group: String, folder: String, path: PathBuf, keep: Option<crate::app::TmpFile>) -> Response {
    let key = fkey(&folder);
    if !is_hex(&key.to_lowercase(), 16) {
        return text(StatusCode::BAD_REQUEST, "save.dmsync belongs in a <TITLE ID> folder\n");
    }
    let title = key.to_lowercase();
    let st2 = st.clone();
    let (g2, t2) = (group.clone(), title.clone());
    let r = tokio::task::spawn_blocking(move || {
        ingest_dmsync(
            &st2.store,
            &path,
            &IngestOpts { group: &g2, title: &t2, device: DEVICE, note_prefix: "NX2Apple", coalesce: true, ignore_lease: false },
        )
    })
    .await;
    drop(keep);
    if matches!(r, Ok(Ok(_))) {
        st.nx2apple.scratch_remove(&key, SAVE_NAME);
    }
    match r {
        Ok(r) => ingest_response(&st, &group, &title, r),
        Err(_) => internal("ingest task"),
    }
}

async fn put(st: Arc<Tenant>, req: Request, group: String, segs: Vec<String>) -> Response {
    if let [name] = segs.as_slice() {
        if is_root_scratch(name) {
            let (parts, body) = req.into_parts();
            let up = match stream_to_tmp(&st, body, &parts.headers).await {
                Ok(u) => u,
                Err(UploadError::TooBig) => return text(StatusCode::PAYLOAD_TOO_LARGE, "too big\n"),
                Err(UploadError::Quota) => return text(StatusCode::PAYLOAD_TOO_LARGE, "storage quota exceeded\n"),
                Err(UploadError::Io(m)) => {
                    tracing::warn!("nx2apple upload failed: {m}");
                    return text(StatusCode::INTERNAL_SERVER_ERROR, "upload failed\n");
                }
            };
            return match st.nx2apple.scratch_put("", name, &up.tmp.path) {
                Ok(existed) => empty(if existed { StatusCode::NO_CONTENT } else { StatusCode::CREATED }),
                Err(c) => text(c, "cannot store file\n"),
            };
        }
    }
    let [folder, file] = segs.as_slice() else {
        return text(StatusCode::FORBIDDEN, "PUT into a <TITLE ID> folder\n");
    };
    if !valid_name(folder) || !valid_name(file) {
        return text(StatusCode::BAD_REQUEST, "bad name\n");
    }
    if !st.nx2apple.folder_exists(&group, folder) {
        return text(StatusCode::CONFLICT, "folder does not exist (MKCOL first)\n");
    }
    let (parts, body) = req.into_parts();
    let up = match stream_to_tmp(&st, body, &parts.headers).await {
        Ok(u) => u,
        Err(UploadError::TooBig) => return text(StatusCode::PAYLOAD_TOO_LARGE, "too big\n"),
        Err(UploadError::Quota) => return text(StatusCode::PAYLOAD_TOO_LARGE, "storage quota exceeded\n"),
        Err(UploadError::Io(m)) => {
            tracing::warn!("nx2apple upload failed: {m}");
            return text(StatusCode::INTERNAL_SERVER_ERROR, "upload failed\n");
        }
    };
    if file == SAVE_NAME && up.size == 0 {
        // Finder creates a new file with an empty PUT, then PUTs the content.
        // Keep the empty file as a placeholder instead of rejecting it.
        if !is_hex(&fkey(folder).to_lowercase(), 16) {
            return text(StatusCode::BAD_REQUEST, "save.dmsync belongs in a <TITLE ID> folder\n");
        }
        if st.nx2apple.cached_save(&group, &fkey(folder).to_lowercase()).is_some() {
            return empty(StatusCode::NO_CONTENT); // a real save is there: leave it alone
        }
        return match st.nx2apple.scratch_put(&fkey(folder), SAVE_NAME, &up.tmp.path) {
            Ok(existed) => empty(if existed { StatusCode::NO_CONTENT } else { StatusCode::CREATED }),
            Err(c) => text(c, "cannot store file\n"),
        };
    }
    if file == SAVE_NAME {
        let path = up.tmp.path.clone();
        return run_ingest(st, group, folder.clone(), path, Some(up.tmp)).await;
    }
    match st.nx2apple.scratch_put(&fkey(folder), file, &up.tmp.path) {
        Ok(existed) => empty(if existed { StatusCode::NO_CONTENT } else { StatusCode::CREATED }),
        Err(c) => text(c, "cannot store file\n"),
    }
}

/// Destination header -> decoded path components below `/nx2apple`.
fn destination(h: &HeaderMap) -> Option<Vec<String>> {
    let d = h.get("destination")?.to_str().ok()?;
    let path = match d.find("://") {
        Some(i) => {
            let rest = &d[i + 3..];
            &rest[rest.find('/')?..]
        }
        None => d,
    };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    segments_of(path)
}

async fn mv(st: Arc<Tenant>, req: Request, group: String, segs: Vec<String>) -> Response {
    let nx = st.nx2apple.clone();
    let [sf, sfile] = segs.as_slice() else {
        return text(StatusCode::FORBIDDEN, "only scratch files can be moved\n");
    };
    if !nx.folder_exists(&group, sf) {
        return text(StatusCode::NOT_FOUND, "not found\n");
    }
    if sfile == SAVE_NAME {
        return text(StatusCode::FORBIDDEN, "save.dmsync cannot be moved\n");
    }
    let Some((src, _, _)) = nx.scratch_get(&fkey(sf), sfile) else {
        return text(StatusCode::NOT_FOUND, "not found\n");
    };
    let Some(dest) = destination(req.headers()) else {
        return text(StatusCode::BAD_REQUEST, "bad Destination\n");
    };
    let [df, dfile] = dest.as_slice() else {
        return text(StatusCode::FORBIDDEN, "bad destination\n");
    };
    if !valid_name(df) || !valid_name(dfile) {
        return text(StatusCode::BAD_REQUEST, "bad name\n");
    }
    if !nx.folder_exists(&group, df) {
        return text(StatusCode::CONFLICT, "destination folder does not exist\n");
    }
    let overwrite_f = req.headers().get("overwrite").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().eq_ignore_ascii_case("f"));
    if dfile == SAVE_NAME {
        // ingest the scratch file; on success it is gone
        let key = fkey(df);
        if overwrite_f && is_hex(&key.to_lowercase(), 16) && nx.cached_save(&group, &key.to_lowercase()).is_some() {
            return text(StatusCode::PRECONDITION_FAILED, "destination exists (Overwrite: F)\n");
        }
        let resp = run_ingest(st.clone(), group, df.clone(), src.clone(), None).await;
        if resp.status().is_success() {
            let _ = fs::remove_file(&src);
        }
        return resp;
    }
    let exists = nx.scratch_get(&fkey(df), dfile).is_some();
    if exists && overwrite_f {
        return text(StatusCode::PRECONDITION_FAILED, "destination exists (Overwrite: F)\n");
    }
    let dst = nx.scratch_path(df, dfile);
    if src == dst {
        return empty(StatusCode::NO_CONTENT);
    }
    match fs::rename(&src, &dst) {
        Ok(()) => empty(if exists { StatusCode::NO_CONTENT } else { StatusCode::CREATED }),
        Err(e) => internal(&e.to_string()),
    }
}

async fn lock(nx: &Nx2Apple, group: &str, req: Request, segs: Vec<String>) -> Response {
    if segs.len() > 2 || (segs.len() == 1 && !is_root_scratch(&segs[0]) && !nx.folder_exists(group, &segs[0])) || (segs.len() == 2 && !nx.folder_exists(group, &segs[0])) {
        return text(StatusCode::NOT_FOUND, "not found\n");
    }
    let href = req.uri().path().to_string();
    let secs = req
        .headers()
        .get("timeout")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').find_map(|t| t.trim().strip_prefix("Second-").and_then(|n| n.parse::<i64>().ok())))
        .unwrap_or(LOCK_SECS)
        .clamp(1, LOCK_SECS);
    let reuse = req
        .headers()
        .get("if")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split('<').filter_map(|p| p.split('>').next()).find(|t| t.starts_with("opaquelocktoken:")).map(|t| t.to_string()));
    let _ = axum::body::to_bytes(req.into_body(), 64 * 1024).await;
    let token = nx.lock_new(&href, secs, reuse.as_deref());
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>0</D:depth><D:timeout>Second-{secs}</D:timeout><D:locktoken><D:href>{token}</D:href></D:locktoken><D:lockroot><D:href>{}</D:href></D:lockroot></D:activelock></D:lockdiscovery></D:prop>\n",
        xml_esc(&href)
    );
    let mut r = xml_resp(StatusCode::OK, body);
    r.headers_mut().insert("lock-token", format!("<{token}>").parse().unwrap());
    r
}

/// Accepts every property change and ignores it (clients set times and attributes after a PUT).
async fn proppatch(req: Request, segs: Vec<String>) -> Response {
    if segs.len() > 2 {
        return text(StatusCode::NOT_FOUND, "not found\n");
    }
    let href = req.uri().path().to_string();
    let Ok(body) = axum::body::to_bytes(req.into_body(), 256 * 1024).await else {
        return text(StatusCode::BAD_REQUEST, "bad body\n");
    };
    let Ok(s) = std::str::from_utf8(&body) else { return text(StatusCode::BAD_REQUEST, "bad body\n") };
    let mut props = String::new();
    if !s.trim().is_empty() {
        let Ok(doc) = roxmltree::Document::parse(s) else { return text(StatusCode::BAD_REQUEST, "bad XML\n") };
        let mut n = 0;
        for p in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "prop" && n.tag_name().namespace() == Some("DAV:")) {
            for c in p.children().filter(|c| c.is_element()) {
                let t = c.tag_name();
                match t.namespace() {
                    Some(ns) => props.push_str(&format!("<p{n}:{0} xmlns:p{n}=\"{1}\"/>", t.name(), xml_esc(ns))),
                    None => props.push_str(&format!("<{0} xmlns=\"\"/>", t.name())),
                }
                n += 1;
            }
        }
    }
    xml_resp(
        StatusCode::MULTI_STATUS,
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>{}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>\n",
            xml_esc(&href)
        ),
    )
}
