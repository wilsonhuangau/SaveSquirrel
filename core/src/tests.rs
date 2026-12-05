use crate::decision::*;
use crate::hash::*;
use crate::http::*;
use crate::meta::*;
use crate::state::*;
use crate::util::*;
use crate::zip::*;
use std::io::{Read, Write};
use std::string::String;
use std::sync::atomic::{AtomicU32, Ordering};
use std::vec::Vec;

static N: AtomicU32 = AtomicU32::new(0);

pub fn tmpdir(tag: &str) -> String {
    let d = std::format!("{}/ssc-{}-{}-{}", std::env::temp_dir().display(), std::process::id(), tag, N.fetch_add(1, Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(root: &str, rel: &str, data: &[u8]) {
    let p = std::format!("{root}/{rel}");
    std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

fn sample_save(root: &str) {
    put(root, "main.sav", &(0..200_000u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
    put(root, "empty.bin", b"");
    put(root, "slot1/data.bin", b"hello world hello world hello world");
    put(root, "slot1/deep/er/x.txt", b"x");
    std::fs::create_dir_all(std::format!("{root}/emptydir")).unwrap();
}

fn meta_bytes() -> Vec<u8> {
    let mut m = SaveMeta::account_save(0x0100_0000_0000_1234, [7u8; 16]);
    m.timestamp = 1234;
    m.save_size = 0x8000;
    m.journal_size = 0x4000;
    m.encode().to_vec()
}

#[test]
fn sha256_vectors() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn meta_roundtrip() {
    let mut m = SaveMeta::account_save(0x0100_0000_0000_1234, [9u8; 16]);
    m.rank = 2;
    m.index = 3;
    m.owner_id = 0x0100_0000_0000_1234;
    m.timestamp = 99;
    m.flags = 5;
    m.save_size = 1 << 20;
    m.journal_size = 1 << 19;
    m.commit_id = 42;
    let b = m.encode();
    assert_eq!(b.len(), 86);
    assert_eq!(&b[0..4], b"JKSV");
    assert_eq!(b[5..13], 0x0100_0000_0000_1234u64.to_le_bytes());
    assert_eq!(b[37], 1);
    assert_eq!(b[85], 1);
    assert_eq!(SaveMeta::decode(&b).unwrap(), m);
    assert!(SaveMeta::decode(&b[..85]).is_err());
    let mut bad = b;
    bad[0] = 0;
    assert!(SaveMeta::decode(&bad).is_err());
}

#[test]
fn content_hash_dir_equals_zip_and_zip_is_deterministic() {
    let d = tmpdir("hash");
    let root = std::format!("{d}/save");
    sample_save(&root);
    let h = hash_dir(&root).unwrap();
    let (z1, z2) = (std::format!("{d}/a.zip"), std::format!("{d}/b.zip"));
    let i1 = write_zip_from_dir(&root, &meta_bytes(), &z1).unwrap();
    let i2 = write_zip_from_dir(&root, &meta_bytes(), &z2).unwrap();
    assert_eq!(i1.content, h);
    assert_eq!(i1.zip_sha, i2.zip_sha);
    assert_eq!(std::fs::read(&z1).unwrap(), std::fs::read(&z2).unwrap());
    assert_eq!(zip_content_hash(&z1, DEFAULT_MAX_TOTAL).unwrap(), h);
    // different meta: same content, different zip
    let mut m2 = meta_bytes();
    m2[49] = 77;
    let z3 = std::format!("{d}/c.zip");
    let i3 = write_zip_from_dir(&root, &m2, &z3).unwrap();
    assert_eq!(i3.content, h);
    assert_ne!(i3.zip_sha, i1.zip_sha);
    // meta in the folder is ignored
    put(&root, ".nx_save_meta.bin", &meta_bytes());
    assert_eq!(hash_dir(&root).unwrap(), h);
    // a change changes it
    put(&root, "slot1/deep/er/x.txt", b"y");
    assert_ne!(hash_dir(&root).unwrap(), h);
    // empty save
    let e = std::format!("{d}/empty");
    std::fs::create_dir_all(&e).unwrap();
    assert_eq!(hash_dir(&e).unwrap(), empty_content());
}

#[test]
fn content_hash_spec_layout() {
    // D/F lines sorted by path, implied dirs, meta excluded
    let mut c = ContentHasher::new();
    c.add_file("b/c.txt", 3, sha256_hex(b"abc"));
    c.add_dir("a/");
    let got = c.finish();
    let text = std::format!("D a\nD b\nF b/c.txt 3 {}\n", sha256_hex(b"abc"));
    assert_eq!(got, sha256_hex(text.as_bytes()));
}

#[test]
fn zip_layout_is_jksv_friendly() {
    let d = tmpdir("layout");
    let root = std::format!("{d}/save");
    sample_save(&root);
    let z = std::format!("{d}/s.zip");
    write_zip_from_dir(&root, &meta_bytes(), &z).unwrap();
    let mut r = ZipReader::open(&z, DEFAULT_MAX_TOTAL).unwrap();
    let names: Vec<&str> = r.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names[0], ".nx_save_meta.bin");
    assert!(names.contains(&"slot1/deep/er/x.txt"));
    assert!(names.contains(&"emptydir")); // explicit only for empty dirs
    assert!(!names.contains(&"slot1")); // implied
    assert_eq!(r.meta().unwrap().unwrap(), meta_bytes());
}

#[test]
fn zip_extract_roundtrip_with_commits() {
    let d = tmpdir("extract");
    let root = std::format!("{d}/save");
    sample_save(&root);
    // larger compressible + incompressible files exercise multi-chunk deflate/inflate
    let mut x = 12345u32;
    let rnd: Vec<u8> = (0..300_000)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect();
    put(&root, "rnd.bin", &rnd);
    put(&root, "zeros.bin", &std::vec![0u8; 3_000_000]);
    let z = std::format!("{d}/s.zip");
    let info = write_zip_from_dir(&root, &meta_bytes(), &z).unwrap();
    assert!(info.size < 700_000, "{}", info.size);
    let dest = std::format!("{d}/out");
    std::fs::create_dir_all(&dest).unwrap();
    let mut commits = 0;
    ZipReader::open(&z, DEFAULT_MAX_TOTAL)
        .unwrap()
        .extract_to(&dest, &mut || {
            commits += 1;
            true
        })
        .unwrap();
    assert!(commits >= 6);
    assert_eq!(hash_dir(&dest).unwrap(), info.content);
    assert_eq!(std::fs::read(std::format!("{dest}/rnd.bin")).unwrap(), rnd);
    assert!(std::path::Path::new(&std::format!("{dest}/emptydir")).is_dir());
    assert!(!std::path::Path::new(&std::format!("{dest}/.nx_save_meta.bin")).exists());
    // commit failure aborts
    let dest2 = std::format!("{d}/out2");
    std::fs::create_dir_all(&dest2).unwrap();
    let mut n = 0;
    assert!(ZipReader::open(&z, DEFAULT_MAX_TOTAL)
        .unwrap()
        .extract_to(&dest2, &mut || {
            n += 1;
            n < 2
        })
        .is_err());
}

fn raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut cd: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let off = out.len() as u32;
        let crc = crc32fast::hash(data);
        let mut lh = std::vec![];
        lh.extend_from_slice(&0x04034b50u32.to_le_bytes());
        lh.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0x50]);
        lh.extend_from_slice(&crc.to_le_bytes());
        lh.extend_from_slice(&(data.len() as u32).to_le_bytes());
        lh.extend_from_slice(&(data.len() as u32).to_le_bytes());
        lh.extend_from_slice(&(name.len() as u16).to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes());
        lh.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&lh);
        out.extend_from_slice(data);
        cd.extend_from_slice(&0x02014b50u32.to_le_bytes());
        cd.extend_from_slice(&[20, 3, 10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0x50]);
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&[0; 12]);
        cd.extend_from_slice(&off.to_le_bytes());
        cd.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

#[test]
fn zip_rejects_unsafe_names_and_caps_and_bad_crc() {
    let d = tmpdir("unsafe");
    for bad in ["../evil", "a/../../evil", "/abs", "a\\b", "c:evil", "a//b", "./x", "a/./b", ""] {
        let p = std::format!("{d}/bad.zip");
        std::fs::write(&p, raw_zip(&[(bad, b"x")])).unwrap();
        assert!(ZipReader::open(&p, DEFAULT_MAX_TOTAL).is_err(), "name {bad:?} must be rejected");
    }
    let p = std::format!("{d}/ok.zip");
    std::fs::write(&p, raw_zip(&[("a/b.txt", b"hello"), ("c.txt", b"world")])).unwrap();
    assert!(ZipReader::open(&p, DEFAULT_MAX_TOTAL).is_ok());
    assert!(ZipReader::open(&p, 9).is_err(), "size cap");
    assert!(ZipReader::open(&p, 10).is_ok());
    let p2 = std::format!("{d}/dup.zip");
    std::fs::write(&p2, raw_zip(&[("a", b"1"), ("a", b"2")])).unwrap();
    assert!(ZipReader::open(&p2, DEFAULT_MAX_TOTAL).is_err());
    let mut z = raw_zip(&[("a.txt", b"hello")]);
    z[30 + 5] ^= 1;
    let p3 = std::format!("{d}/crc.zip");
    std::fs::write(&p3, z).unwrap();
    assert!(ZipReader::open(&p3, DEFAULT_MAX_TOTAL).unwrap().content_hash().is_err());
    let p4 = std::format!("{d}/g.zip");
    std::fs::write(&p4, b"not a zip at all, not even close really").unwrap();
    assert!(ZipReader::open(&p4, DEFAULT_MAX_TOTAL).is_err());
}

#[test]
fn foreign_zip_from_python_is_readable() {
    let d = tmpdir("py");
    let script = std::format!(
        "import zipfile\nz=zipfile.ZipFile('{d}/f.zip','w',zipfile.ZIP_DEFLATED)\nz.writestr('a.txt','hello '*1000)\nz.writestr('dir/b.bin',bytes(range(256))*50)\nz.writestr('dir/',b'')\nz.writestr('stored.txt','plain',compress_type=zipfile.ZIP_STORED)\nz.close()\n"
    );
    let ok = std::process::Command::new("python3").args(["-I", "-c", &script]).status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        std::eprintln!("python3 not available, skipping");
        return;
    }
    let mut r = ZipReader::open(&std::format!("{d}/f.zip"), DEFAULT_MAX_TOTAL).unwrap();
    let dest = std::format!("{d}/out");
    std::fs::create_dir_all(&dest).unwrap();
    r.extract_to(&dest, &mut || true).unwrap();
    assert_eq!(std::fs::read_to_string(std::format!("{dest}/a.txt")).unwrap(), "hello ".repeat(1000));
    assert_eq!(std::fs::read(std::format!("{dest}/dir/b.bin")).unwrap().len(), 12800);
    assert_eq!(std::fs::read_to_string(std::format!("{dest}/stored.txt")).unwrap(), "plain");
    assert_eq!(r.content_hash().unwrap(), hash_dir(&dest).unwrap());
}

#[test]
fn zip_from_core_is_readable_by_python() {
    let d = tmpdir("pyread");
    let root = std::format!("{d}/save");
    sample_save(&root);
    let z = std::format!("{d}/s.zip");
    write_zip_from_dir(&root, &meta_bytes(), &z).unwrap();
    let script = std::format!(
        "import zipfile,sys\nz=zipfile.ZipFile('{z}')\nassert z.testzip() is None\nn=z.namelist()\nassert n[0]=='.nx_save_meta.bin' and len(z.read(n[0]))==86\nassert z.read('slot1/data.bin')==b'hello world hello world hello world'\nassert 'emptydir/' in n\nassert all(i.date_time[:3]==(2020,1,1) for i in z.infolist())\n"
    );
    match std::process::Command::new("python3").args(["-I", "-c", &script]).status() {
        Ok(s) => assert!(s.success(), "python zipfile rejected our zip"),
        Err(_) => std::eprintln!("python3 not available, skipping"),
    }
}

#[test]
fn config_and_misc_parsing() {
    let c = crate::config::parse("# c\nserver=http://10.0.0.5:8080/\ntoken = abc \n[x]\ndevice=oled\nidle_interval=60\nrelaunch=0\nenabled=1\n");
    assert_eq!(c.server, "http://10.0.0.5:8080");
    assert_eq!(c.token, "abc");
    assert_eq!(c.device, "oled");
    assert_eq!(c.idle_interval, 60);
    assert!(!c.relaunch && c.enabled);
    assert_eq!(parse_rfc3339("2026-11-25T10:00:00Z"), Some(1_795_600_800));
    assert_eq!(parse_rfc3339("2026-11-25T18:00:00+08:00"), Some(1_795_600_800));
    assert_eq!(b64_decode(&b64_encode(b"hello\x00\xff")).unwrap(), b"hello\x00\xff");
    assert_eq!(unhex(&hex(&[1, 2, 255])).unwrap(), [1, 2, 255]);
    assert_eq!(relative_zh(1000, 990), "刚刚");
    assert_eq!(relative_zh(10_000, 10_000 - 7200), "2小时前");
    assert_eq!(fmt_utc(1_795_600_800), "2026-11-25 10:00");
    let u = parse_url("http://nas.local:8080/base/").unwrap();
    assert_eq!((u.host.as_str(), u.port, u.base.as_str()), ("nas.local", 8080, "/base"));
    assert!(!u.tls);
    let u = parse_url("https://saves.example.com/").unwrap();
    assert_eq!((u.host.as_str(), u.port, u.base.as_str(), u.tls), ("saves.example.com", 443, "", true));
    let u = parse_url("https://[::1]:8443/b").unwrap();
    assert_eq!((u.host.as_str(), u.port, u.base.as_str(), u.tls), ("::1", 8443, "/b", true));
    assert_eq!(parse_url("http://x").unwrap().port, 80);
    assert!(parse_url("ftp://x").is_err());
    assert!(parse_url("saves.example.com").is_err());
    use crate::cmd::*;
    let t = "0100000000001234";
    assert_eq!(parse(&std::format!("restore u1 {t} 3")).unwrap(), Command::Restore { uid: "u1".into(), title: t.into(), rev: 3 });
    assert!(parse("restore u1 XYZ 3").is_err());
    assert!(parse(&std::format!("policy u1 {t} ask maybe")).is_err());
    assert_eq!(parse("pause").unwrap(), Command::Pause);
    assert!(parse("rm -rf").is_err());
}

// ---- decisions ---------------------------------------------------------------------------

fn head(rev: u64, content: &str) -> Head {
    Head { profile: "p".into(), title: "0100000000001234".into(), rev, content: content.into(), zip_sha: "z".into(), saved_at: 1000, device: "oled".into(), ..Default::default() }
}

fn st(base_rev: u64, base: &str, local: &str) -> SaveState {
    SaveState { base_rev, base_content: base.into(), local_content: local.into(), last_sync: 1, ..Default::default() }
}

fn facts<'a>(local: &'a str, state: Option<&'a SaveState>, remote: Option<&'a Head>, empty: &'a str) -> Facts<'a> {
    Facts { now: 1100, enabled: true, device: "lite", title_name: "塞尔达", local, empty, state, remote }
}

#[test]
fn decisions_launch_and_exit_tables() {
    let e = "EMPTY";
    let s = st(1, "A", "A");
    let h2 = head(2, "B");
    let d = decide_launch(&facts("A", Some(&s), Some(&h2), e));
    assert_eq!(d.action, Action::Update);
    let p = d.prompt.as_ref().unwrap();
    assert_eq!(p.title, "云端有新存档");
    assert!(p.body.contains("塞尔达") && p.body.contains("来自 oled，1分钟前"), "{}", p.body);
    assert_eq!(p.buttons[0].label, "更新并重启游戏");
    assert_eq!(p.buttons[1].label, "使用本机存档");
    let d = decide_launch(&facts("A2", Some(&s), Some(&h2), e));
    assert_eq!(d.action, Action::Conflict);
    assert_eq!(d.prompt.as_ref().unwrap().buttons[0].label, "使用云端存档（本机存档会备份）");
    let d = decide_launch(&facts("A2", Some(&s), Some(&head(1, "A")), e));
    assert_eq!(d.action, Action::None);
    assert!(d.local_changed && !d.remote_changed);
    assert_eq!(decide_launch(&facts("A", Some(&s), Some(&head(5, "A")), e)).action, Action::None);
    let d = decide_exit(&facts("A2", Some(&s), Some(&head(1, "A")), e));
    assert_eq!(d.action, Action::Upload);
    let p = d.prompt.unwrap();
    assert_eq!(p.title, "上传存档到云端？");
    assert_eq!(p.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["上传", "不上传", "总是上传此游戏"]);
    let d = decide_exit(&facts("A2", Some(&s), Some(&h2), e));
    assert_eq!(d.action, Action::Conflict);
    let p = d.prompt.unwrap();
    assert_eq!(p.title, "云端存档已被 oled 更新");
    assert_eq!(p.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["覆盖云端", "不上传"]);
    assert_eq!(decide_exit(&facts("A", Some(&s), Some(&h2), e)).action, Action::None);
    assert_eq!(decide_exit(&facts("A", Some(&s), Some(&head(1, "A")), e)).action, Action::None);
}

#[test]
fn decisions_first_contact_policies_lock_blocked() {
    let e = "EMPTY";
    let h = head(3, "R");
    let d = decide_launch(&facts("R", None, Some(&h), e));
    assert!(d.adopt && d.action == Action::None && d.first_contact);
    assert_eq!(decide_launch(&facts(e, None, Some(&h), e)).action, Action::Update);
    assert_eq!(decide_launch(&facts("L", None, Some(&h), e)).action, Action::Conflict);
    assert_eq!(decide_launch(&facts("L", None, None, e)).action, Action::None);
    assert_eq!(decide_exit(&facts("L", None, None, e)).action, Action::Upload);
    assert_eq!(decide_exit(&facts(e, None, None, e)).action, Action::None);
    let mut s = st(1, "A", "A");
    let h2 = head(2, "B");
    s.policy_down = "always".into();
    let d = decide_launch(&facts("A", Some(&s), Some(&h2), e));
    assert!(d.auto && d.action == Action::Update && d.prompt.is_none());
    let d = decide_launch(&facts("A2", Some(&s), Some(&h2), e));
    assert!(!d.auto && d.action == Action::Conflict, "conflicts are never automatic");
    s.policy_down = "never".into();
    assert_eq!(decide_launch(&facts("A", Some(&s), Some(&h2), e)).action, Action::None);
    s.policy_up = "always".into();
    let d = decide_exit(&facts("A2", Some(&s), Some(&head(1, "A")), e));
    assert!(d.auto && d.action == Action::Upload);
    s.policy_up = "never".into();
    assert_eq!(decide_exit(&facts("A2", Some(&s), Some(&head(1, "A")), e)).action, Action::None);
    let mut hl = head(2, "B");
    hl.lease = Some(Lease { device: "oled".into(), until: 0 });
    let s = st(1, "A", "A");
    assert_eq!(decide_launch(&facts("A", Some(&s), Some(&hl), e)).action, Action::Locked);
    hl.lease = Some(Lease { device: "lite".into(), until: 0 });
    assert_eq!(decide_launch(&facts("A", Some(&s), Some(&hl), e)).action, Action::Update);
    let mut sb = st(1, "A", "A");
    sb.status = ST_BLOCKED.into();
    assert_eq!(decide_launch(&facts("A", Some(&sb), Some(&h2), e)).action, Action::Update);
    assert_eq!(decide_exit(&facts("A2", Some(&sb), Some(&h2), e)).action, Action::Blocked);
    let mut f = facts("A", Some(&s), Some(&h2), e);
    f.enabled = false;
    assert_eq!(decide_launch(&f).action, Action::None);
    let j = decide_launch(&facts("A", Some(&s), Some(&h2), e)).to_json(Some(&h2));
    assert_eq!(j["action"], "update");
    assert_eq!(j["prompt"]["buttons"][0]["id"], "update");
}

#[test]
fn decision_via_scan_cache() {
    // A rootless launch feeds the cached scan hash into the same pure decision.
    let e = "EMPTY";
    let mut s = st(1, "A", "A");
    s.scan_content = "A".into();
    let h2 = head(2, "B");
    assert_eq!(decide_launch(&facts(&s.scan_content, Some(&s), Some(&h2), e)).action, Action::Update);
    s.scan_content = "A2".into();
    assert_eq!(decide_launch(&facts(&s.scan_content, Some(&s), Some(&h2), e)).action, Action::Conflict);
    s.scan_content = "A".into();
    assert_eq!(decide_launch(&facts(&s.scan_content, Some(&s), Some(&head(1, "A")), e)).action, Action::None);
}

// ---- http --------------------------------------------------------------------------------

fn serve_once(response: Vec<u8>) -> (u16, std::thread::JoinHandle<Vec<u8>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
            if let Some(i) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&req[..i]).to_string();
                let cl = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                while req.len() < i + 4 + cl {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                }
                break;
            }
        }
        s.write_all(&response).unwrap();
        req
    });
    (port, h)
}

#[test]
fn http_content_length_chunked_and_file_bodies() {
    let d = tmpdir("http");
    let body = br#"{"ok":true}"#;
    let mut r = std::format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Save-Rev: 7\r\n\r\n", body.len()).into_bytes();
    r.extend_from_slice(body);
    let (port, h) = serve_once(r);
    let c = Client::new(&std::format!("http://127.0.0.1:{port}"), "tok", "dev1").unwrap();
    let resp = c.request("GET", "/api/v2/ping", &[], Body::None, Sink::Mem).unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.header("x-save-rev"), Some("7"));
    assert_eq!(resp.json().unwrap()["ok"], true);
    let req = String::from_utf8(h.join().unwrap()).unwrap();
    assert!(req.starts_with("GET /api/v2/ping HTTP/1.1\r\n"));
    assert!(req.contains("Authorization: Bearer tok\r\n") && req.contains("X-Device: dev1\r\n") && req.contains("Connection: close\r\n"));

    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 253) as u8).collect();
    let mut r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for ch in payload.chunks(30_000) {
        r.extend_from_slice(std::format!("{:x}\r\n", ch.len()).as_bytes());
        r.extend_from_slice(ch);
        r.extend_from_slice(b"\r\n");
    }
    r.extend_from_slice(b"0\r\n\r\n");
    let (port, h) = serve_once(r);
    let c = Client::new(&std::format!("http://127.0.0.1:{port}"), "", "").unwrap();
    let out = std::format!("{d}/dl.bin");
    let resp = c.request("GET", "/x", &[], Body::None, Sink::File(&out)).unwrap();
    assert_eq!(resp.written, payload.len() as u64);
    assert_eq!(std::fs::read(&out).unwrap(), payload);
    h.join().unwrap();

    let (port, h) = serve_once(b"HTTP/1.1 423 Locked\r\nContent-Length: 6\r\n\r\nlocked".to_vec());
    let c = Client::new(&std::format!("http://127.0.0.1:{port}"), "", "").unwrap();
    let resp = c.request("GET", "/x", &[], Body::None, Sink::File(&out)).unwrap();
    assert_eq!((resp.status, resp.text().as_str()), (423, "locked"));
    h.join().unwrap();

    let up = std::format!("{d}/up.bin");
    std::fs::write(&up, &payload).unwrap();
    let (port, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".to_vec());
    let c = Client::new(&std::format!("http://127.0.0.1:{port}/base"), "", "").unwrap();
    let resp = c.request("PUT", "/up", &[("X-Test", "1".into())], Body::File(&up), Sink::Mem).unwrap();
    assert_eq!(resp.status, 200);
    let req = h.join().unwrap();
    assert!(req.starts_with(b"PUT /base/up HTTP/1.1"));
    assert!(req.ends_with(&payload));

    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let c = Client::new(&std::format!("http://127.0.0.1:{port}"), "", "").unwrap();
    assert!(matches!(c.request("GET", "/", &[], Body::None, Sink::Mem), Err(Error::Net(_))));
}

fn serve_seq(responses: Vec<Vec<u8>>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let mut reqs = Vec::new();
        for r in responses {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 8192];
            let mut req = Vec::new();
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                if let Some(i) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&req[..i]).to_ascii_lowercase();
                    let cl = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                    if req.len() >= i + 4 + cl {
                        break;
                    }
                }
            }
            reqs.push(String::from_utf8_lossy(&req).into_owned());
            s.write_all(&r).unwrap();
        }
        reqs
    });
    (port, h)
}

fn http_json(status: &str, body: &str) -> Vec<u8> {
    std::format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

#[test]
fn pairing_config_unpair_and_auth_error() {
    use crate::engine::Core;
    let d = tmpdir("pair");
    let cfg = std::format!("{d}/config.ini");
    let mut c = Core::open(&std::format!("{d}/work"), &cfg).unwrap();
    assert!(!c.configured());
    assert_eq!(c.check_launch(r#"{"uid":"u1","title":"0100000000001234","root":"/nonexistent"}"#)["reason"], "not configured");
    c.command("device_default Switch Lite 9");
    let (port, h) = serve_seq(std::vec![
        http_json("200 OK", r#"{"token":"tok123","device":"Switch Lite 9"}"#),
        http_json("200 OK", r#"{"ok":true}"#),
        http_json("200 OK", "[]"),
        http_json("401 Unauthorized", r#"{"error":"device revoked"}"#),
    ]);
    let url = std::format!("http://127.0.0.1:{port}");
    assert_eq!(c.command("pair http://127.0.0.1:1 12x")["ok"], false);
    let r = c.command(&std::format!("pair {url} 123456"));
    assert_eq!(r["result"], "paired", "{r}");
    assert!(c.configured());
    let ini = std::fs::read_to_string(&cfg).unwrap();
    assert!(ini.contains("token=tok123") && ini.contains("device=Switch Lite 9") && ini.contains(&std::format!("server={url}")), "{ini}");
    let st = c.status();
    assert_eq!(st["configured"], true);
    assert_eq!(st["pair"]["state"], "ok");
    assert_eq!(st["config"]["token_set"], true);
    assert!(!st.to_string().contains("tok123"));
    assert_eq!(c.command("config idle_interval 900")["ok"], true);
    assert_eq!(c.command("config idle_interval 30")["ok"], false);
    assert_eq!(c.status()["config"]["idle_interval"], 900);
    let r = c.command("test");
    assert_eq!(r["ok"], false);
    let st = c.status();
    assert_eq!(st["auth_error"], true);
    assert_eq!(st["test"]["state"], "error");
    let reqs = h.join().unwrap();
    assert!(reqs[0].starts_with("POST /api/v2/pair ") && reqs[0].contains(r#""code":"123456""#));
    assert!(reqs[3].contains("Authorization: Bearer tok123"));
    // changing the server clears the token
    assert_eq!(c.command("config server http://10.0.0.9:8080/")["ok"], true);
    assert!(!c.configured());
    assert_eq!(c.status()["config"]["server"], "http://10.0.0.9:8080");
    assert_eq!(c.command("unpair")["ok"], true);
    assert_eq!(c.status()["auth_error"], false);
}

#[test]
fn moved_to_another_group_resets_base_and_keeps_policies() {
    use crate::engine::Core;
    let d = tmpdir("moved");
    let work = std::format!("{d}/work");
    let cfg = std::format!("{d}/config.ini");
    let (t1, t2, t3) = ("0100000000001001", "0100000000001002", "0100000000001003");
    let same = std::format!("{d}/same");
    let diff = std::format!("{d}/diff");
    let empty = std::format!("{d}/empty");
    put(&same, "a.bin", b"cloud");
    put(&diff, "a.bin", b"local edit");
    std::fs::create_dir_all(&empty).unwrap();
    let cloud = hash_dir(&same).unwrap();
    // state written by an older run: bases belong to group "old", policies customised
    let mut s = State::default();
    for (uid, title, local) in [("u1", t1, cloud.clone()), ("u2", t2, "old-local".to_string()), ("u3", t3, "old-local".to_string())] {
        let mut x = SaveState { profile: "old".into(), base_rev: 3, base_content: "oldbase".into(), local_content: local, ..SaveState::default() };
        x.policy_down = "always".into();
        x.policy_up = "never".into();
        x.status = ST_PENDING.to_string();
        x.scan_content = "scan".into();
        s.saves.insert(key(uid, title), x);
    }
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(std::format!("{work}/state.json"), serde_json::to_string(&s).unwrap()).unwrap();
    let (port, h) = serve_seq(std::vec![
        http_json("200 OK", r#"{"map":[{"uid":"u1","profile":"g-1","name":"G"},{"uid":"u2","profile":"g-1","name":"G"},{"uid":"u3","profile":"g-1","name":"G"}]}"#),
        http_json("200 OK", &std::format!(r#"[{{"profile":"g-1","title":"{t1}","rev":9,"content":"{cloud}","device":"x","saved_at":100}}]"#)),
        http_json("200 OK", r#"{"ok":true,"device":"sw","expires":9999999999}"#),
        http_json("200 OK", &std::format!(r#"[{{"profile":"g-1","title":"{t2}","rev":9,"content":"{cloud}","device":"x","saved_at":100}}]"#)),
        http_json("200 OK", &std::format!(r#"[{{"profile":"g-1","title":"{t3}","rev":9,"content":"{cloud}","device":"x","saved_at":100}}]"#)),
    ]);
    std::fs::write(&cfg, std::format!("server=http://127.0.0.1:{port}\ntoken=t\ndevice=sw\n")).unwrap();
    let mut c = Core::open(&work, &cfg).unwrap();
    let r = c.register(r#"[{"uid":"u1","nickname":"a"},{"uid":"u2","nickname":"b"},{"uid":"u3","nickname":"c"}]"#);
    assert_eq!(r["ok"], true, "{r}");
    // identical save: adopted silently
    let r = c.check_launch(&std::format!(r#"{{"uid":"u1","title":"{t1}","root":"{same}"}}"#));
    assert_eq!(r["action"], "none", "{r}");
    // empty local save: update
    let r = c.check_launch(&std::format!(r#"{{"uid":"u2","title":"{t2}","root":"{empty}"}}"#));
    assert_eq!(r["action"], "update", "{r}");
    // different local save: conflict, never a silent overwrite
    let r = c.check_launch(&std::format!(r#"{{"uid":"u3","title":"{t3}","root":"{diff}"}}"#));
    assert_eq!(r["action"], "conflict", "{r}");
    h.join().unwrap();
    let st = State::load(&std::format!("{work}/state.json"));
    let a = &st.saves[&key("u1", t1)];
    assert_eq!((a.profile.as_str(), a.base_rev, a.status.as_str()), ("g-1", 9, ST_SYNCED));
    for (u, t) in [("u1", t1), ("u2", t2), ("u3", t3)] {
        let x = &st.saves[&key(u, t)];
        assert_eq!((x.policy_down.as_str(), x.policy_up.as_str(), x.profile.as_str()), ("always", "never", "g-1"), "{u}");
        assert_ne!(x.base_content, "oldbase");
    }
}

// ---- play time (DESIGN 9.5), offline parts ----
fn play_core(tag: &str) -> (String, crate::engine::Core) {
    let d = tmpdir(tag);
    let c = crate::engine::Core::open(&d, &std::format!("{d}/config.ini")).unwrap();
    (d, c)
}

#[test]
fn play_session_queue_and_short_sessions() {
    let (d, mut c) = play_core("play1");
    let t = "0100000000010000";
    let uid = "11111111111111111111111111111111";
    assert_eq!(c.command(&std::format!("play_begin - {t} 1700000000"))["ok"], true);
    assert_eq!(c.command(&std::format!("play_uid {uid}"))["ok"], true);
    for i in 1..=10 {
        c.command(&std::format!("play_tick 30 {}", 1700000000 + i * 30));
    }
    let r = c.command("play_end 1700000310");
    assert_eq!(r["queued"], true);
    assert_eq!(r["secs"], 300);
    let q = std::fs::read_to_string(std::format!("{d}/playtime.jsonl")).unwrap();
    let v: serde_json::Value = serde_json::from_str(q.lines().next().unwrap()).unwrap();
    assert_eq!(v["uid"], uid);
    assert_eq!(v["start"], 1700000000);
    assert_eq!(v["end"], 1700000310);
    assert_eq!(v["secs"], 300);
    assert!(!std::path::Path::new(&std::format!("{d}/playing.json")).exists());
    // a 5 s session is not recorded
    c.command(&std::format!("play_begin {uid} {t} 1700001000"));
    c.command("play_tick 5 1700001005");
    assert_eq!(c.command("play_end 1700001005")["queued"], false);
    assert_eq!(c.status()["play"]["queued"], 1);
    // bad input
    assert_eq!(c.command("play_begin xyz 01 5")["ok"], false);
    assert_eq!(c.command("play_tick 30 1700001005")["playing"], false, "no open session: harmless");
}

#[test]
fn play_checkpoint_survives_a_crash() {
    let (d, mut c) = play_core("play2");
    let t = "0100000000020000";
    c.command(&std::format!("play_begin 22222222222222222222222222222222 {t} 1700000000"));
    for i in 1..=5 {
        c.command(&std::format!("play_tick 60 {}", 1700000000 + i * 60));
    }
    // a further tick under the checkpoint interval is lost on a crash, that is fine
    c.command("play_tick 20 1700000320");
    drop(c); // power loss: no play_end
    assert!(std::path::Path::new(&std::format!("{d}/playing.json")).exists());
    let c2 = crate::engine::Core::open(&d, &std::format!("{d}/config.ini")).unwrap();
    assert!(!std::path::Path::new(&std::format!("{d}/playing.json")).exists());
    let q = std::fs::read_to_string(std::format!("{d}/playtime.jsonl")).unwrap();
    let v: serde_json::Value = serde_json::from_str(q.lines().next().unwrap()).unwrap();
    assert_eq!(v["secs"], 300);
    assert_eq!(v["end"], 1700000300);
    assert_eq!(c2.play.queued, 1);
}

#[test]
fn play_totals_kept_until_configured_and_pair_code_parsed() {
    let (d, mut c) = play_core("play3");
    let j = r#"[{"uid":"11111111111111111111111111111111","title":"0100000000010000","playtime_s":3600,"launches":2,"first":1,"last":2},{"uid":"bad","title":"x","playtime_s":5}]"#;
    let r = c.play_totals(j);
    assert_eq!(r["sent"], false);
    let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::format!("{d}/play_totals.json")).unwrap()).unwrap();
    assert_eq!(f["totals"].as_array().unwrap().len(), 1, "invalid entries dropped");
    assert_eq!(c.play_totals("not json")["ok"], false);
    let cfg = crate::config::parse("server=http://x:1\npair_code=123456\n");
    assert_eq!(cfg.pair_code, "123456");
    assert!(!crate::config::render(&cfg).contains("pair_code"), "never written back");
}
