#![allow(dead_code)]
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, request::Builder};
use bytes::Bytes;
use http_body_util::BodyExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use savesync_server::archive::{SaveMeta, hex};
use savesync_server::{AppState, Config, build};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower::ServiceExt;

pub const TOKEN: &str = "tok-0123456789abcdef";
pub const USER: &str = "admin";
pub const PASS: &str = "s3cret-pass";

pub struct Opts {
    pub keep: usize,
    pub max_bytes: u64,
    pub pass: &'static str,
}
impl Default for Opts {
    fn default() -> Self {
        Opts { keep: 30, max_bytes: 64 << 20, pass: PASS }
    }
}

pub struct App {
    pub router: Router,
    pub st: Arc<AppState>,
    pub dir: tempfile::TempDir,
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}
impl Resp {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("not json ({e}): {:?}", String::from_utf8_lossy(&self.body)))
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn hdr(&self, k: &str) -> String {
        self.headers.get(k).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
    }
}

pub fn basic() -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASS}")))
}

pub fn config(dir: &Path, o: &Opts) -> Config {
    Config {
        listen: ":0".into(),
        data: dir.to_path_buf(),
        token: TOKEN.into(),
        user: USER.into(),
        pass: o.pass.into(),
        keep: o.keep,
        max_bytes: o.max_bytes,
        trust_proxy: false,
        public_url: String::new(),
        console_url: String::new(),
        titledb: "off".into(),
        titledb_url: String::new(),
    }
}

impl App {
    pub fn new() -> App {
        App::with(Opts::default())
    }
    pub fn with(o: Opts) -> App {
        let dir = tempfile::tempdir().unwrap();
        let (router, st) = build(config(dir.path(), &o)).unwrap();
        App { router, st, dir }
    }
    /// A new server instance on the same data dir (restart).
    pub fn restart(self, o: Opts) -> App {
        let (router, st) = build(config(self.dir.path(), &o)).unwrap();
        App { router, st, dir: self.dir }
    }
    /// The admin tenant's folder (the pre-accounts data root).
    pub fn data(&self) -> PathBuf {
        self.st.admin().dir().to_path_buf()
    }
    /// The server's data root.
    pub fn root(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }

    pub async fn send(&self, b: Builder, body: impl Into<Body>) -> Resp {
        send_to(self.router.clone(), b, body).await
    }

    /// API request with the device token.
    pub async fn api(&self, method: &str, path: &str, device: &str, body: Vec<u8>) -> Resp {
        let mut b = Request::builder().method(method).uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {TOKEN}"));
        if !device.is_empty() {
            b = b.header("x-device", device);
        }
        self.send(b, body).await
    }
    pub async fn get(&self, path: &str) -> Resp {
        self.api("GET", path, "", vec![]).await
    }
    pub async fn post_json(&self, path: &str, v: serde_json::Value) -> Resp {
        let b = Request::builder().method("POST").uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {TOKEN}"));
        self.send(b, serde_json::to_vec(&v).unwrap()).await
    }
    pub async fn put_json(&self, path: &str, v: serde_json::Value) -> Resp {
        let b = Request::builder().method("PUT").uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {TOKEN}"));
        self.send(b, serde_json::to_vec(&v).unwrap()).await
    }

    /// register users of a device; returns profile ids in order
    pub async fn register(&self, device: &str, users: &[(&str, &str)]) -> Vec<String> {
        let us: Vec<_> = users.iter().map(|(u, n)| serde_json::json!({"uid":u,"nickname":n})).collect();
        let r = self.post_json("/devices/register", serde_json::json!({"device":device,"users":us})).await;
        assert_eq!(r.status, 200, "{}", r.text());
        r.json()["map"].as_array().unwrap().iter().map(|m| m["profile"].as_str().unwrap().to_string()).collect()
    }

    /// DAV request with Basic auth.
    pub async fn dav(&self, method: &str, path: &str, body: Vec<u8>) -> Resp {
        let b = Request::builder().method(method).uri(format!("/dav{path}")).header("authorization", basic()).header("depth", "1");
        self.send(b, body).await
    }

    pub async fn upload(&self, profile: &str, title: &str, z: &Z, base: u64, device: &str) -> Resp {
        self.upload_raw(profile, title, &z.bytes, &sha_hex(&z.bytes), &z.content, base, device, &[]).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload_raw(&self, profile: &str, title: &str, bytes: &[u8], sha: &str, content: &str, base: u64, device: &str, extra: &[(&str, &str)]) -> Resp {
        let mut b = Request::builder()
            .method("PUT")
            .uri(format!("/api/v2/saves/{profile}/{title}/data"))
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-save-sha256", sha)
            .header("x-save-content", content)
            .header("x-save-base-rev", base.to_string());
        if !device.is_empty() {
            b = b.header("x-device", device);
        }
        for (k, v) in extra {
            b = b.header(*k, *v);
        }
        self.send(b, bytes.to_vec()).await
    }
}

pub async fn send_to(router: Router, b: Builder, body: impl Into<Body>) -> Resp {
    let resp = router.oneshot(b.body(body.into()).unwrap()).await.unwrap();
    let (parts, body) = resp.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    Resp { status: parts.status, headers: parts.headers, body }
}

pub fn sha_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

pub fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

pub fn uid(n: u8) -> String {
    format!("{:02x}{}", n, "ab".repeat(15))
}
pub fn uid_bytes(n: u8) -> [u8; 16] {
    let mut b = [0xab; 16];
    b[0] = n;
    b
}
pub fn title_hex(t: u64) -> String {
    format!("{t:016x}")
}

pub const TITLE: u64 = 0x01006a800016e000;

pub struct Z {
    pub bytes: Vec<u8>,
    pub content: String,
}

/// Independent implementation of the DESIGN section 2 content hash (kept separate from the
/// server's so the two check each other).
pub fn spec_content_hash(files: &[(&str, &[u8])], dirs: &[&str]) -> String {
    let mut m: BTreeMap<String, String> = BTreeMap::new();
    let add_parents = |m: &mut BTreeMap<String, String>, p: &str| {
        let parts: Vec<&str> = p.split('/').collect();
        for i in 1..parts.len() {
            let d = parts[..i].join("/");
            m.entry(d.clone()).or_insert(format!("D {d}\n"));
        }
    };
    for d in dirs {
        let d = d.trim_end_matches('/');
        add_parents(&mut m, d);
        m.insert(d.to_string(), format!("D {d}\n"));
    }
    for (p, b) in files {
        add_parents(&mut m, p);
        m.insert(p.to_string(), format!("F {p} {} {}\n", b.len(), sha_hex(b)));
    }
    let all: String = m.values().cloned().collect();
    sha_hex(all.as_bytes())
}

pub fn default_meta(title: u64, uid: [u8; 16]) -> SaveMeta {
    SaveMeta {
        revision: 1,
        application_id: title,
        account_id: uid,
        system_save_id: 0,
        save_data_type: 1,
        save_data_rank: 0,
        save_data_index: 0,
        owner_id: 0,
        timestamp: 1_700_000_000,
        flags: 0,
        save_data_size: 0x80_0000,
        journal_size: 0x40_0000,
        commit_id: 7,
        save_data_space_id: 1,
    }
}

/// Builds a JKSV-style zip. `meta: None` leaves the meta file out.
pub fn build_zip_with(meta: Option<&SaveMeta>, files: &[(&str, &[u8])], dirs: &[&str], deflate: bool) -> Z {
    use zip::write::SimpleFileOptions;
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let method = if deflate { zip::CompressionMethod::Deflated } else { zip::CompressionMethod::Stored };
    let o = SimpleFileOptions::default().compression_method(method);
    for d in dirs {
        w.add_directory(*d, o).unwrap();
    }
    for (p, b) in files {
        w.start_file(*p, o).unwrap();
        w.write_all(b).unwrap();
    }
    if let Some(m) = meta {
        w.start_file(".nx_save_meta.bin", o).unwrap();
        w.write_all(&m.encode()).unwrap();
    }
    let bytes = w.finish().unwrap().into_inner();
    Z { bytes, content: spec_content_hash(files, dirs) }
}

pub fn build_zip(title: u64, uid: [u8; 16], files: &[(&str, &[u8])]) -> Z {
    build_zip_with(Some(&default_meta(title, uid)), files, &[], true)
}

/// JKSV's PROPFIND parsing rules: every `<response>` has direct children `<href>` and
/// `<propstat><prop><resourcetype>`; files must have `<getcontentlength>`.
/// Returns (href, is_dir, length).
pub fn jksv_parse(xml: &str) -> Vec<(String, bool, Option<u64>)> {
    let doc = roxmltree::Document::parse(xml).expect("PROPFIND body is XML");
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "multistatus");
    fn child<'a, 'b>(n: roxmltree::Node<'a, 'b>, name: &str) -> Option<roxmltree::Node<'a, 'b>> {
        n.children().find(|c| c.is_element() && c.tag_name().name() == name)
    }
    let mut out = vec![];
    for resp in root.children().filter(|c| c.is_element()) {
        assert_eq!(resp.tag_name().name(), "response");
        let href = child(resp, "href").expect("response/href");
        let ps = child(resp, "propstat").expect("response/propstat");
        let prop = child(ps, "prop").expect("propstat/prop");
        let rt = child(prop, "resourcetype").expect("prop/resourcetype");
        let is_dir = child(rt, "collection").is_some();
        let len = child(prop, "getcontentlength").map(|n| n.text().unwrap_or("").trim().parse::<u64>().expect("numeric length"));
        if !is_dir {
            assert!(len.is_some(), "file without getcontentlength: {}", href.text().unwrap_or(""));
        }
        out.push((href.text().unwrap_or("").to_string(), is_dir, len));
    }
    out
}

pub fn href_name(href: &str) -> String {
    let last = href.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    percent_encoding::percent_decode_str(last).decode_utf8_lossy().to_string()
}

// ---------------------------------------------------------------- NX2Apple / management helpers

impl App {
    /// Request with Basic auth to any path (WebDAV or API), optional extra headers.
    pub async fn basic_req(&self, method: &str, path: &str, body: Vec<u8>, headers: &[(&str, &str)]) -> Resp {
        let mut b = Request::builder().method(method).uri(path).header("authorization", basic());
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        self.send(b, body).await
    }

    /// `/nx2apple` request (Basic auth, Depth 1 unless overridden).
    pub async fn nx(&self, method: &str, path: &str, body: Vec<u8>, headers: &[(&str, &str)]) -> Resp {
        let mut b = Request::builder().method(method).uri(format!("/nx2apple{path}")).header("authorization", basic()).header("depth", "1");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        self.send(b, body).await
    }

    /// `/api/v2` request with Basic auth and an optional JSON body.
    pub async fn admin(&self, method: &str, path: &str, body: Option<serde_json::Value>) -> Resp {
        let b = Request::builder().method(method).uri(format!("/api/v2{path}")).header("authorization", basic());
        self.send(b, body.map(|v| serde_json::to_vec(&v).unwrap()).unwrap_or_default()).await
    }

    pub async fn set_nx2apple(&self, group: Option<&str>) -> Resp {
        self.admin("PUT", "/nx2apple", Some(serde_json::json!({ "group": group }))).await
    }

    /// Upload as a Switch (force off, base = current head).
    pub async fn put_save(&self, group: &str, z: &Z, device: &str) -> Resp {
        let t = title_hex(TITLE);
        let base = self.get(&format!("/saves/{group}/{t}")).await;
        let base = if base.status == 200 { base.json()["rev"].as_u64().unwrap() } else { 0 };
        self.upload(group, &t, z, base, device).await
    }

    /// Group with `device`'s user registered; returns the group id.
    pub async fn group_of(&self, device: &str, uid_n: u8, nick: &str) -> String {
        self.register(device, &[(&uid(uid_n), nick)]).await.remove(0)
    }

    pub async fn heads(&self, group: &str) -> Vec<serde_json::Value> {
        self.get(&format!("/saves?profile={group}")).await.json().as_array().unwrap().clone()
    }

    pub async fn history(&self, group: &str, title: &str) -> Vec<serde_json::Value> {
        self.get(&format!("/saves/{group}/{title}")).await.json()["history"].as_array().unwrap().clone()
    }
}

/// A `save.dmsync` for `files` (+ explicit `dirs`), written the way the server writes them, with
/// `device` in the header (the hash does not cover it).
pub fn dmsync_bytes(title: u64, files: &[(&str, &[u8])], dirs: &[&str], saved: i64, device: &str) -> Vec<u8> {
    let z = build_zip_with(Some(&default_meta(title, [0; 16])), files, dirs, true);
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), &z.bytes).unwrap();
    let mut out = vec![];
    savesync_server::dmsync::encode_zip(f.path(), title, saved, &mut out).unwrap();
    let mut d = device.as_bytes().to_vec();
    d.resize(64, 0);
    out[80..144].copy_from_slice(&d);
    out
}

/// Content hash (DESIGN 2) of what `dmsync_bytes` stores.
pub fn dmsync_content(files: &[(&str, &[u8])], dirs: &[&str]) -> String {
    spec_content_hash(files, dirs)
}

/// Content hash of the decoded `save/` tree of a dmsync file.
pub fn decoded_content(bytes: &[u8]) -> String {
    let ds = savesync_server::dmsync::decode(bytes.to_vec(), 64 << 20).expect("decodes");
    ds.to_zip_vec(None).expect("zips").1
}

pub fn title_up() -> String {
    title_hex(TITLE).to_uppercase()
}
