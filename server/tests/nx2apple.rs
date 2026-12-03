mod common;
use axum::http::Request;
use common::*;
use savesync_server::archive::inspect_zip;

const DEV_A: &str = "switch-a";
const IPHONE: &str = "iPhone 17";
const TS: i64 = 1_764_000_000;
const NOTICE: &str = "未启用-请在网页的连接页选择组.txt";

fn t() -> String {
    title_hex(TITLE)
}
fn url() -> String {
    format!("/{}/save.dmsync", title_up())
}
fn save(content: &str) -> Z {
    build_zip(TITLE, uid_bytes(1), &[("save.bin", content.as_bytes()), ("sub/m.txt", b"meta")])
}
fn files(c: &'static str) -> Vec<(&'static str, &'static [u8])> {
    vec![("save.bin", c.as_bytes()), ("sub/m.txt", b"meta")]
}
fn dm(c: &'static str, saved: i64) -> Vec<u8> {
    dmsync_bytes(TITLE, &files(c), &[], saved, IPHONE)
}

/// App with a group "wilson" that has a Switch head `v1` and NX2Apple switched on for it.
async fn on() -> (App, String) {
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    (app, g)
}

// ---------------------------------------------------------------- off / settings

#[tokio::test]
async fn off_is_404_and_settings_api() {
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    // no group configured: read-only root with one explanation file (after auth)
    let notice = format!("/{}", enc(NOTICE));
    let r = app.nx("PROPFIND", "/", vec![], &[]).await;
    assert_eq!(r.status, 207);
    let names: Vec<String> = jksv_parse(&r.text()).iter().skip(1).map(|e| href_name(&e.0)).collect();
    assert_eq!(names, vec![NOTICE.to_string()]);
    assert!(app.nx("OPTIONS", "/", vec![], &[]).await.status.is_success());
    let r = app.nx("GET", &notice, vec![], &[]).await;
    assert_eq!(r.status, 200);
    let body = r.text();
    assert!(body.contains("连接") && body.contains("NX2Apple") && body.contains("选择"), "{body}");
    assert_eq!(app.nx("PROPFIND", &notice, vec![], &[]).await.status, 207);
    for m in ["PUT", "MKCOL", "DELETE", "LOCK", "UNLOCK", "MOVE", "PROPPATCH", "COPY"] {
        assert_eq!(app.nx(m, "/", vec![], &[]).await.status, 403, "{m} /");
        assert_eq!(app.nx(m, &url(), vec![], &[]).await.status, 403, "{m} file");
        assert_eq!(app.nx(m, &notice, vec![], &[]).await.status, 403, "{m} notice");
    }
    for m in ["GET", "PROPFIND"] {
        assert_eq!(app.nx(m, &url(), vec![], &[]).await.status, 404, "{m} file");
        assert_eq!(app.nx(m, "/other.txt", vec![], &[]).await.status, 404, "{m} other");
    }
    assert_eq!(app.send(Request::builder().method("PROPFIND").uri("/nx2apple/"), vec![]).await.status, 401, "Basic auth like /dav");
    assert_eq!(app.send(Request::builder().uri("/nx2apple/").header("authorization", format!("Bearer {TOKEN}")), vec![]).await.status, 401);
    // settings API
    let r = app.get("/nx2apple").await;
    assert_eq!(r.status, 200);
    assert!(r.json()["group"].is_null());
    assert_eq!(app.put_json("/nx2apple", serde_json::json!({"group":g})).await.status, 403, "changing it needs the web login");
    assert_eq!(app.set_nx2apple(Some("nope")).await.status, 404);
    assert_eq!(app.set_nx2apple(Some("Bad Id!")).await.status, 400);
    let r = app.set_nx2apple(Some(&g)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["group"], g.as_str());
    assert_eq!(app.get("/nx2apple").await.json()["group"], g.as_str());
    // stored in profiles.json, other keys kept
    let pf: serde_json::Value = serde_json::from_slice(&std::fs::read(app.data().join("profiles.json")).unwrap()).unwrap();
    assert_eq!(pf["nx2apple"]["group"], g.as_str());
    assert!(pf["profiles"].is_array());
    assert_eq!(app.nx("PROPFIND", "/", vec![], &[]).await.status, 207);
    // the group cannot be deleted while it is the NX2Apple group
    assert_eq!(app.admin("DELETE", &format!("/groups/{g}"), None).await.status, 409);
    // and off again
    let r = app.set_nx2apple(None).await;
    assert_eq!(r.status, 200);
    assert!(r.json()["group"].is_null());
    let r = app.nx("PROPFIND", "/", vec![], &[]).await;
    assert_eq!(jksv_parse(&r.text()).len(), 2, "root + notice again");
    assert!(app.get("/activity?limit=50").await.json().as_array().unwrap().iter().any(|e| e["kind"] == "nx2apple_config"));
}

// ---------------------------------------------------------------- listing

#[tokio::test]
async fn propfind_shape_get_head_range_and_options() {
    let (app, _g) = on().await;
    // root: itself + one folder per title with a head
    let r = app.nx("PROPFIND", "/", vec![], &[]).await;
    assert_eq!(r.status, 207);
    let l = jksv_parse(&r.text());
    assert_eq!(l.len(), 2, "{}", r.text());
    assert!(l[0].1 && l[0].0.starts_with("/nx2apple"));
    assert_eq!(l[1].0, format!("/nx2apple/{}/", title_up()));
    assert!(l[1].1);
    // depth 0 on the root
    let r = app.nx("PROPFIND", "/", vec![], &[("depth", "0")]).await;
    assert_eq!(jksv_parse(&r.text()).len(), 1);

    // title folder: save.dmsync with real size, saved_at and the content hash as ETag
    let r = app.nx("PROPFIND", &format!("/{}/", title_up()), vec![], &[]).await;
    assert_eq!(r.status, 207, "{}", r.text());
    let l = jksv_parse(&r.text());
    assert_eq!(l.len(), 2);
    assert_eq!(href_name(&l[1].0), "save.dmsync");
    assert!(!l[1].1);
    let get = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(get.status, 200);
    assert_eq!(l[1].2, Some(get.body.len() as u64), "listed size is the real size");
    assert_eq!(&get.body[..8], b"DMSYNC1\n");
    let head = app.heads(&app.st.admin().store.nx2apple_group().unwrap()).await.remove(0);
    let xml = r.text();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let prop = |name: &str| doc.descendants().filter(|n| n.tag_name().name() == name).nth(1).map(|n| n.text().unwrap_or("").to_string());
    assert_eq!(prop("getetag").unwrap().trim_matches('"'), head["content"].as_str().unwrap());
    assert_eq!(get.hdr("etag").trim_matches('"'), head["content"].as_str().unwrap());
    let lm = chrono::DateTime::parse_from_rfc2822(&prop("getlastmodified").unwrap()).unwrap().timestamp();
    assert_eq!(lm, head["saved_at"].as_i64().unwrap());
    // folder-level lookups are case-insensitive for the title id
    assert_eq!(app.nx("PROPFIND", &format!("/{}/", t()), vec![], &[]).await.status, 207);
    // HEAD, Range (clients resume / probe)
    let h = app.nx("HEAD", &url(), vec![], &[]).await;
    assert_eq!(h.status, 200);
    assert_eq!(h.hdr("content-length"), get.body.len().to_string());
    let r = app.nx("GET", &url(), vec![], &[("range", "bytes=0-7")]).await;
    assert_eq!(r.status, 206);
    assert_eq!(&r.body[..], b"DMSYNC1\n");
    // unknown paths
    assert_eq!(app.nx("GET", "/0100000000000001/save.dmsync", vec![], &[]).await.status, 404);
    assert_eq!(app.nx("PROPFIND", "/nothing/", vec![], &[]).await.status, 404);
    // OPTIONS advertises class 2 (locking) and the write methods
    let o = app.nx("OPTIONS", "/", vec![], &[]).await;
    assert!(o.status.is_success());
    assert!(o.hdr("dav").contains('2'), "DAV: {}", o.hdr("dav"));
    let allow = o.hdr("allow");
    for m in ["PUT", "MOVE", "DELETE", "MKCOL", "LOCK", "UNLOCK", "PROPPATCH", "PROPFIND"] {
        assert!(allow.contains(m), "{m} in {allow}");
    }
}

#[tokio::test]
async fn mkcol_folder_appears_empty_and_is_remembered() {
    let (app, _g) = on().await;
    let other = "0100AAAAAAAA1000";
    assert_eq!(app.nx("MKCOL", &format!("/{other}"), vec![], &[]).await.status, 201);
    assert_eq!(app.nx("MKCOL", &format!("/{other}"), vec![], &[]).await.status, 405, "exists");
    assert_eq!(app.nx("MKCOL", &format!("/{}", title_up()), vec![], &[]).await.status, 405, "a title with a head exists already");
    assert_eq!(app.nx("MKCOL", &format!("/{other}/sub"), vec![], &[]).await.status, 403);
    let r = app.nx("PROPFIND", "/", vec![], &[]).await;
    let names: Vec<String> = jksv_parse(&r.text()).iter().skip(1).map(|e| href_name(&e.0)).collect();
    assert_eq!(names, vec![title_up(), other.to_string()]);
    let r = app.nx("PROPFIND", &format!("/{other}/"), vec![], &[]).await;
    assert_eq!(r.status, 207);
    assert_eq!(jksv_parse(&r.text()).len(), 1, "only the folder itself");
    assert_eq!(app.nx("GET", &format!("/{other}/save.dmsync"), vec![], &[]).await.status, 404);
    // remembered in nx2apple.json, also across a restart
    assert!(std::fs::read_to_string(app.data().join("nx2apple.json")).unwrap().contains(other));
    let app = app.restart(Opts::default());
    assert_eq!(app.nx("PROPFIND", &format!("/{other}/"), vec![], &[]).await.status, 207);
    // folder deletes are refused
    assert_eq!(app.nx("DELETE", &format!("/{other}"), vec![], &[]).await.status, 403);
    assert_eq!(app.nx("DELETE", "/nothere", vec![], &[]).await.status, 404);
    // PUT needs the folder
    assert_eq!(app.nx("PUT", "/0100BBBBBBBB1000/save.dmsync", dm("x", TS), &[]).await.status, 409);
}

// ---------------------------------------------------------------- Switch -> NX2Apple

#[tokio::test]
async fn switch_upload_changes_the_file_and_it_decodes_to_the_new_content() {
    let (app, g) = on().await;
    let a = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(a.status, 200);
    assert_eq!(decoded_content(&a.body), dmsync_content(&files("v1"), &[]));
    // the file lands in the cache
    let cache: Vec<_> = std::fs::read_dir(app.data().join("nx2apple-cache")).unwrap().flatten().collect();
    assert_eq!(cache.len(), 1);

    assert_eq!(app.put_save(&g, &save("v2"), "switch-b").await.status, 200);
    let b = app.nx("GET", &url(), vec![], &[]).await;
    assert_ne!(a.body, b.body);
    assert_ne!(a.hdr("etag"), b.hdr("etag"));
    assert_eq!(decoded_content(&b.body), dmsync_content(&files("v2"), &[]));
    // invalidated by key: only the newest generated file stays
    let cache: Vec<_> = std::fs::read_dir(app.data().join("nx2apple-cache")).unwrap().flatten().collect();
    assert_eq!(cache.len(), 1, "{cache:?}");
    // the listing reports the new size
    let r = app.nx("PROPFIND", &format!("/{}/", title_up()), vec![], &[]).await;
    assert_eq!(jksv_parse(&r.text())[1].2, Some(b.body.len() as u64));

    // a stale cache file of an older head is pruned by maintenance
    let stale = app.data().join("nx2apple-cache").join(format!("{g}.{}.1.abc.dmsync", title_up()));
    std::fs::write(&stale, b"old").unwrap();
    std::fs::write(app.data().join("nx2apple-cache").join(".tmp-junk"), b"x").unwrap();
    app.st.maintenance();
    assert!(!stale.exists());
    assert_eq!(std::fs::read_dir(app.data().join("nx2apple-cache")).unwrap().flatten().count(), 2, "head file + fresh .tmp- file kept");
}

#[tokio::test]
async fn hash_round_trip_zip_to_dmsync_and_back_creates_no_revision() {
    let (app, g) = on().await;
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("a/b/c.bin", b"\x00\x01\x02"), ("empty.txt", b""), ("\u{5b58}\u{6863}.dat", b"zz")], &["empty_dir", "a/x"], true);
    assert_eq!(app.put_save(&g, &z, DEV_A).await.status, 200);
    let before = app.history(&g, &t()).await.len();
    let got = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(got.status, 200);
    let r = app.nx("PUT", &url(), got.body.to_vec(), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    assert_eq!(app.history(&g, &t()).await.len(), before, "identical content: no new revision");
    assert!(!app.get("/activity?limit=50").await.json().as_array().unwrap().iter().any(|e| e["kind"] == "nx2apple_upload"));
}

// ---------------------------------------------------------------- NX2Apple -> server

#[tokio::test]
async fn put_ingest_new_head_visible_in_saves_and_dav() {
    let (app, g) = on().await;
    let r1 = app.heads(&g).await.remove(0);
    let r = app.nx("PUT", &url(), dm("from-iphone", TS), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let heads = app.heads(&g).await;
    assert_eq!(heads.len(), 1);
    let h = &heads[0];
    assert_eq!(h["rev"], 2);
    assert_eq!(h["device"], "NX2Apple");
    assert_eq!(h["saved_at"], TS);
    assert_eq!(h["content"], dmsync_content(&files("from-iphone"), &[]).as_str());
    let hist = app.history(&g, &t()).await;
    assert_eq!(hist.len(), 2, "previous head stays in history (force semantics)");
    assert_eq!(hist[1]["note"], format!("NX2Apple ({IPHONE})").as_str());
    assert_eq!(hist[0]["rev"], r1["rev"]);
    // meta copied from the group head: same uid / sizes
    let blob = app.data().join("saves").join(&g).join(t()).join("r2.zip");
    let ins = inspect_zip(&blob, 1 << 30).unwrap();
    assert_eq!(ins.meta.account_id, uid_bytes(1));
    assert_eq!(ins.meta.save_data_size, 0x80_0000);
    // /dav lists it and serves the same bytes
    let list = app.dav("PROPFIND", &format!("/{}/", title_up()), vec![]).await;
    let files_listed: Vec<_> = jksv_parse(&list.text()).into_iter().filter(|e| !e.1).collect();
    assert_eq!(files_listed.len(), 2);
    let on_disk = std::fs::read(&blob).unwrap();
    assert!(files_listed.iter().any(|e| e.2 == Some(on_disk.len() as u64)));
    // and NX2Apple sees its own upload back as the head: same ETag, equal content
    let g2 = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(g2.hdr("etag").trim_matches('"'), h["content"].as_str().unwrap());
    // activity
    let ev = app.get("/activity?limit=50").await.json();
    let e = ev.as_array().unwrap().iter().find(|e| e["kind"] == "nx2apple_upload").unwrap();
    assert_eq!(e["device"], "NX2Apple");
    assert_eq!(e["group"], g.as_str());
    assert_eq!(e["title"], t().as_str());
    assert_eq!(e["rev"], 2);
}

#[tokio::test]
async fn ingest_into_an_empty_group_uses_fresh_meta_and_now_for_saved_zero() {
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    assert_eq!(app.nx("MKCOL", &format!("/{}", title_up()), vec![], &[]).await.status, 201);
    assert_eq!(app.nx("GET", &url(), vec![], &[]).await.status, 404, "no head yet");
    let now = app.st.admin().store.now();
    let r = app.nx("PUT", &url(), dm("first", 0), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let h = app.heads(&g).await.remove(0);
    assert_eq!(h["rev"], 1);
    assert!((h["saved_at"].as_i64().unwrap() - now).abs() < 5, "saved 0 means now");
    let ins = inspect_zip(&app.data().join("saves").join(&g).join(t()).join("r1.zip"), 1 << 30).unwrap();
    assert_eq!(ins.meta.application_id, TITLE);
    assert_eq!(ins.meta.account_id, [0u8; 16]);
    assert_eq!(ins.meta.save_data_type, 1);
    // the title now has a head: it is listed and readable
    assert_eq!(app.nx("GET", &url(), vec![], &[]).await.status, 200);
}

#[tokio::test]
async fn bad_files_are_rejected_and_nothing_is_stored() {
    let (app, g) = on().await;
    let good = dm("v9", TS);
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    let mut bad_hash = good.clone();
    bad_hash[20] ^= 1; // first hash character
    let truncated = good[..good.len() - 20].to_vec();
    let mut trailing = good.clone();
    trailing.extend(b"junk");
    for (name, body) in [("magic", bad_magic), ("hash", bad_hash), ("truncated", truncated), ("trailing", trailing), ("text", b"hello".to_vec())] {
        let r = app.nx("PUT", &url(), body, &[]).await;
        assert_eq!(r.status, 400, "{name}: {}", r.text());
    }
    // title in the header differs from the folder
    let other = dmsync_bytes(0x0100_AAAA_BBBB_0000, &files("x"), &[], TS, IPHONE);
    assert_eq!(app.nx("PUT", &url(), other, &[]).await.status, 400);
    // a title folder name is required for save.dmsync
    assert_eq!(app.nx("MKCOL", "/misc", vec![], &[]).await.status, 201);
    assert_eq!(app.nx("PUT", "/misc/save.dmsync", good.clone(), &[]).await.status, 400);
    // nothing was stored, nothing left in tmp
    assert_eq!(app.history(&g, &t()).await.len(), 1);
    assert_eq!(std::fs::read_dir(app.data().join("tmp")).unwrap().flatten().filter(|e| e.path().is_file()).count(), 0);
}

#[tokio::test]
async fn finder_empty_put_then_content_put_ingests() {
    // Finder copies a new file as: PUT (0 bytes), PROPFIND, LOCK, PUT (content)
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    let folder = format!("/{}/", title_up());
    assert_eq!(app.nx("MKCOL", &folder, vec![], &[]).await.status, 201);
    assert_eq!(app.nx("PROPFIND", &url(), vec![], &[]).await.status, 404);
    let r = app.nx("PUT", &url(), vec![], &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    // the placeholder is visible as an empty file, nothing is stored
    let l = app.nx("PROPFIND", &folder, vec![], &[]).await;
    let names: Vec<_> = jksv_parse(&l.text()).iter().skip(1).map(|e| href_name(&e.0)).collect();
    assert_eq!(names, vec!["save.dmsync".to_string()]);
    assert_eq!(app.nx("GET", &url(), vec![], &[]).await.body.len(), 0);
    assert!(app.heads(&g).await.is_empty());
    // the content arrives
    let r = app.nx("PUT", &url(), dm("from-finder", TS), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let h = app.heads(&g).await.remove(0);
    assert_eq!(h["content"], dmsync_content(&files("from-finder"), &[]).as_str());
    let l = app.nx("PROPFIND", &folder, vec![], &[]).await;
    assert_eq!(jksv_parse(&l.text()).len(), 2, "folder + one save.dmsync");
    assert!(app.nx("GET", &url(), vec![], &[]).await.body.len() > 0);
    // an empty PUT over a real save changes nothing
    assert_eq!(app.nx("PUT", &url(), vec![], &[]).await.status, 204);
    assert_eq!(app.history(&g, &t()).await.len(), 1);
    assert!(app.nx("GET", &url(), vec![], &[]).await.body.len() > 0);
    // an abandoned placeholder can be deleted; a real save still cannot
    let other = "/0100AAAABBBB0000/save.dmsync";
    assert_eq!(app.nx("MKCOL", "/0100AAAABBBB0000", vec![], &[]).await.status, 201);
    assert_eq!(app.nx("PUT", other, vec![], &[]).await.status, 201);
    assert_eq!(app.nx("DELETE", other, vec![], &[]).await.status, 204);
    assert_eq!(app.nx("PROPFIND", other, vec![], &[]).await.status, 404);
    assert_eq!(app.nx("DELETE", &url(), vec![], &[]).await.status, 403);
    // not in a title folder
    assert_eq!(app.nx("MKCOL", "/misc", vec![], &[]).await.status, 201);
    assert_eq!(app.nx("PUT", "/misc/save.dmsync", vec![], &[]).await.status, 400);
}

#[tokio::test]
async fn save_device_only_is_422_and_too_large_is_413() {
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    assert_eq!(app.nx("MKCOL", &format!("/{}", title_up()), vec![], &[]).await.status, 201);
    // a valid dmsync whose only file is under save_device/
    let mut body = vec![];
    let path = "save_device/dev.bin";
    let content = b"dev";
    let mut e = vec![2u8, 0];
    e.extend((path.len() as u16).to_le_bytes());
    e.extend(0u16.to_le_bytes());
    e.extend([0u8, 0]);
    e.extend((content.len() as u64).to_le_bytes());
    let mut hash_in = e.clone();
    e.extend(0i64.to_le_bytes());
    hash_in.extend(path.as_bytes());
    hash_in.extend(content);
    use sha2::{Digest, Sha256};
    let mut sh = Sha256::new();
    sh.update(&e[..16]);
    sh.update(path.as_bytes());
    sh.update(content);
    let hx = hex_of(&sh.finalize()[..16]);
    body.extend(b"DMSYNC1\n");
    body.extend(1u32.to_le_bytes());
    body.extend(1u32.to_le_bytes());
    body.extend(hx.as_bytes());
    body.extend(TS.to_le_bytes());
    let mut tt = title_up().into_bytes();
    tt.resize(24, 0);
    body.extend(tt);
    body.extend([0u8; 64]);
    body.extend(&e);
    body.extend(path.as_bytes());
    body.extend(content);
    body.extend(b"DMSYNCE\n");
    let r = app.nx("PUT", &url(), body, &[]).await;
    assert_eq!(r.status, 422, "{}", r.text());
    assert!(app.heads(&g).await.is_empty());

    // size cap
    let small = App::with(Opts { max_bytes: 4096, ..Opts::default() });
    let g = small.group_of(DEV_A, 1, "Wilson").await;
    small.set_nx2apple(Some(&g)).await;
    small.nx("MKCOL", &format!("/{}", title_up()), vec![], &[]).await;
    let big = vec![0x5au8; 3000];
    let f: Vec<(&str, &[u8])> = vec![("big1", &big), ("big2", &big)];
    let r = small.nx("PUT", &url(), dmsync_bytes(TITLE, &f, &[], TS, IPHONE), &[]).await;
    assert_eq!(r.status, 413, "{}", r.text());
    assert!(small.heads(&g).await.is_empty());
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::test]
async fn switch_lease_blocks_ingest_with_423() {
    let (app, g) = on().await;
    assert_eq!(app.api("POST", &format!("/saves/{g}/{}/lease", t()), "switch-a", vec![]).await.status, 200);
    let r = app.nx("PUT", &url(), dm("blocked", TS), &[]).await;
    assert_eq!(r.status, 423, "{}", r.text());
    assert_eq!(app.history(&g, &t()).await.len(), 1);
    // refusals are in the activity log
    let ev = app.get("/activity?limit=50").await.json();
    let e = ev.as_array().unwrap().iter().find(|e| e["kind"] == "refused").expect("refused event");
    assert!(e["detail"].as_str().unwrap().starts_with("423"));
    // NX2Apple retries later: lease released -> goes through
    assert_eq!(app.api("DELETE", &format!("/saves/{g}/{}/lease", t()), "switch-a", vec![]).await.status, 200);
    assert_eq!(app.nx("PUT", &url(), dm("blocked", TS), &[]).await.status, 201);
    assert_eq!(app.history(&g, &t()).await.len(), 2);
    // an expired lease does not block either
    assert_eq!(app.api("POST", &format!("/saves/{g}/{}/lease", t()), "switch-a", vec![]).await.status, 200);
    app.st.admin().store.advance_clock(601);
    assert_eq!(app.nx("PUT", &url(), dm("later", TS + 10), &[]).await.status, 201);
}

#[tokio::test]
async fn coalescing_replaces_only_a_young_nx2apple_head() {
    let (app, g) = on().await; // r1 = Switch
    // a Switch head is never replaced
    assert_eq!(app.nx("PUT", &url(), dm("n1", TS), &[]).await.status, 201);
    let revs = |h: &[serde_json::Value]| h.iter().map(|r| r["rev"].as_u64().unwrap()).collect::<Vec<_>>();
    assert_eq!(revs(&app.history(&g, &t()).await), vec![1, 2]);
    // within 15 minutes: replaces r2 (new number, old zip gone, numbers not reused)
    app.st.admin().store.advance_clock(14 * 60);
    let r = app.nx("PUT", &url(), dm("n2", TS + 1), &[]).await;
    assert_eq!(r.status, 201);
    assert_eq!(revs(&app.history(&g, &t()).await), vec![1, 3]);
    let dir = app.data().join("saves").join(&g).join(t());
    assert!(!dir.join("r2.zip").exists(), "replaced revision's zip is deleted");
    assert!(dir.join("r3.zip").exists() && dir.join("r1.zip").exists());
    let ix = app.get(&format!("/saves/{g}/{}", t())).await.json();
    assert_eq!(ix["rev"], 3);
    assert_eq!(ix["next_rev"], 4);
    // identical to the head: nothing changes, not even the window
    assert_eq!(app.nx("PUT", &url(), dm("n2", TS + 1), &[]).await.status, 201);
    assert_eq!(revs(&app.history(&g, &t()).await), vec![1, 3]);
    // r3 is older than 15 minutes now (uploaded_at counts from its own upload): a new revision
    app.st.admin().store.advance_clock(16 * 60);
    assert_eq!(app.nx("PUT", &url(), dm("n3", TS + 2), &[]).await.status, 201);
    assert_eq!(revs(&app.history(&g, &t()).await), vec![1, 3, 4]);
    // a Switch revision on top is never replaced by NX2Apple
    assert_eq!(app.put_save(&g, &save("sw"), "switch-b").await.status, 200);
    assert_eq!(app.nx("PUT", &url(), dm("n4", TS + 3), &[]).await.status, 201);
    assert_eq!(revs(&app.history(&g, &t()).await), vec![1, 3, 4, 5, 6]);
    // a pinned NX2Apple head is kept as well
    assert_eq!(app.nx("PUT", &url(), dm("n5", TS + 4), &[]).await.status, 201);
    let h = app.heads(&g).await.remove(0);
    assert_eq!(h["device"], "NX2Apple");
    let n = h["rev"].as_u64().unwrap();
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{}/revs/{n}", t()), Some(serde_json::json!({"pinned":true}))).await.status, 200);
    assert_eq!(app.nx("PUT", &url(), dm("n6", TS + 5), &[]).await.status, 201);
    assert!(app.history(&g, &t()).await.iter().any(|r| r["rev"] == n), "pinned head survives coalescing");
}

// ---------------------------------------------------------------- scratch files, MOVE

#[tokio::test]
async fn temp_file_put_then_move_ingests() {
    let (app, g) = on().await;
    let tmpname = format!("/{}/save.dmsync.part", title_up());
    let body = dm("via-move", TS);
    let r = app.nx("PUT", &tmpname, body.clone(), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    // listed, readable, nothing ingested yet
    let l = app.nx("PROPFIND", &format!("/{}/", title_up()), vec![], &[]).await;
    let names: Vec<_> = jksv_parse(&l.text()).iter().skip(1).map(|e| href_name(&e.0)).collect();
    assert_eq!(names, vec!["save.dmsync".to_string(), "save.dmsync.part".to_string()]);
    assert_eq!(app.nx("GET", &tmpname, vec![], &[]).await.body.to_vec(), body);
    assert_eq!(app.history(&g, &t()).await.len(), 1);
    // overwrite: F while the destination exists -> 412
    let dest = format!("http://localhost:8080/nx2apple/{}/save.dmsync", title_up());
    let r = app.nx("MOVE", &tmpname, vec![], &[("destination", &dest), ("overwrite", "F")]).await;
    assert_eq!(r.status, 412);
    assert_eq!(app.history(&g, &t()).await.len(), 1);
    // MOVE onto save.dmsync ingests (Overwrite: T / default)
    let r = app.nx("MOVE", &tmpname, vec![], &[("destination", &dest), ("overwrite", "T")]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let h = app.heads(&g).await.remove(0);
    assert_eq!(h["device"], "NX2Apple");
    assert_eq!(h["content"], dmsync_content(&files("via-move"), &[]).as_str());
    assert_eq!(app.nx("GET", &tmpname, vec![], &[]).await.status, 404, "scratch file is gone after the move");
    // a ._ AppleDouble file is kept as scratch too and can be deleted
    let ad = format!("/{}/._save.dmsync", title_up());
    assert_eq!(app.nx("PUT", &ad, vec![0, 5, 22, 7], &[]).await.status, 201);
    assert_eq!(app.nx("PUT", &ad, vec![0, 5, 22, 8], &[]).await.status, 204, "overwrite");
    assert_eq!(app.nx("DELETE", &ad, vec![], &[]).await.status, 204);
    assert_eq!(app.nx("DELETE", &ad, vec![], &[]).await.status, 404);
    // a temp name moved to another temp name (relative destination path)
    let a = format!("/{}/a.tmp", title_up());
    app.nx("PUT", &a, b"1".to_vec(), &[]).await;
    let r = app.nx("MOVE", &a, vec![], &[("destination", &format!("/nx2apple/{}/b.tmp", title_up()))]).await;
    assert_eq!(r.status, 201);
    assert_eq!(app.nx("GET", &format!("/{}/b.tmp", title_up()), vec![], &[]).await.body.to_vec(), b"1");
    // a failing ingest by MOVE reports the error and stores nothing
    let bad = format!("/{}/bad.tmp", title_up());
    app.nx("PUT", &bad, b"not a dmsync".to_vec(), &[]).await;
    let r = app.nx("MOVE", &bad, vec![], &[("destination", &dest)]).await;
    assert_eq!(r.status, 400);
    assert_eq!(app.history(&g, &t()).await.len(), 2);
}

#[tokio::test]
async fn scratch_files_expire_after_an_hour() {
    let (app, _g) = on().await;
    let p = format!("/{}/x.part", title_up());
    assert_eq!(app.nx("PUT", &p, b"abc".to_vec(), &[]).await.status, 201);
    assert_eq!(app.nx("GET", &p, vec![], &[]).await.status, 200);
    app.st.admin().store.advance_clock(3500);
    assert_eq!(app.nx("GET", &p, vec![], &[]).await.status, 200);
    app.st.admin().store.advance_clock(200);
    assert_eq!(app.nx("GET", &p, vec![], &[]).await.status, 404);
    let l = app.nx("PROPFIND", &format!("/{}/", title_up()), vec![], &[]).await;
    assert_eq!(jksv_parse(&l.text()).len(), 2, "folder + save.dmsync only");
    // maintenance removes expired files nobody asked for
    app.nx("PUT", &p, b"abc".to_vec(), &[]).await;
    app.st.admin().store.advance_clock(3700);
    app.st.maintenance();
    let dir = app.data().join("tmp").join("nx2apple");
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
}

#[tokio::test]
async fn save_dmsync_cannot_be_deleted_or_moved() {
    let (app, g) = on().await;
    assert_eq!(app.nx("DELETE", &url(), vec![], &[]).await.status, 403);
    assert_eq!(app.nx("DELETE", &format!("/{}", title_up()), vec![], &[]).await.status, 403);
    assert_eq!(app.nx("DELETE", "/", vec![], &[]).await.status, 403);
    let dest = format!("/nx2apple/{}/other.dmsync", title_up());
    assert_eq!(app.nx("MOVE", &url(), vec![], &[("destination", &dest)]).await.status, 403);
    assert_eq!(app.nx("MOVE", &format!("/{}", title_up()), vec![], &[("destination", "/nx2apple/ZZ")]).await.status, 403);
    assert_eq!(app.nx("COPY", &url(), vec![], &[("destination", &dest)]).await.status, 403);
    assert_eq!(app.nx("PATCH", &url(), vec![], &[]).await.status, 405);
    assert_eq!(app.nx("GET", &url(), vec![], &[]).await.status, 200);
    assert_eq!(app.history(&g, &t()).await.len(), 1);
}

#[tokio::test]
async fn lock_unlock_and_proppatch_are_accepted() {
    let (app, _g) = on().await;
    let body = br#"<?xml version="1.0" encoding="utf-8"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype><D:owner><D:href>me</D:href></D:owner></D:lockinfo>"#.to_vec();
    let new_file = format!("/{}/new.part", title_up());
    for path in [url(), new_file.clone(), format!("/{}/", title_up())] {
        let r = app.nx("LOCK", &path, body.clone(), &[("timeout", "Second-600"), ("depth", "0")]).await;
        assert_eq!(r.status, 200, "LOCK {path}: {}", r.text());
        let tok = r.hdr("lock-token");
        assert!(tok.starts_with("<opaquelocktoken:") && tok.ends_with('>'), "{tok}");
        let xml = r.text();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        assert!(doc.descendants().any(|n| n.tag_name().name() == "locktoken"));
        assert!(r.text().contains(tok.trim_matches(['<', '>'])));
        // refresh
        let r2 = app.nx("LOCK", &path, vec![], &[("if", &format!("({tok})"))]).await;
        assert_eq!(r2.status, 200);
        assert_eq!(r2.hdr("lock-token"), tok);
        assert_eq!(app.nx("UNLOCK", &path, vec![], &[("lock-token", &tok)]).await.status, 204);
    }
    assert_eq!(app.nx("LOCK", "/0100CCCCCCCC1000/x", body, &[]).await.status, 404);
    // PROPPATCH echoes the properties with 200
    let pp = br#"<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop><Z:Win32LastModifiedTime>Mon, 01 Jan 2026 00:00:00 GMT</Z:Win32LastModifiedTime></D:prop></D:set></D:propertyupdate>"#.to_vec();
    let r = app.nx("PROPPATCH", &url(), pp, &[]).await;
    assert_eq!(r.status, 207, "{}", r.text());
    assert!(r.text().contains("Win32LastModifiedTime") && r.text().contains("200 OK"));
    assert_eq!(app.nx("PROPPATCH", &url(), b"<not xml".to_vec(), &[]).await.status, 400);
    // a Finder-style sequence on a new file: LOCK, PUT (temp), PROPPATCH, MOVE onto save.dmsync, UNLOCK
    let tmp = format!("/{}/.save.dmsync.sb-1234", title_up());
    let l = app.nx("LOCK", &tmp, vec![], &[]).await;
    assert_eq!(l.status, 200);
    assert_eq!(app.nx("PUT", &tmp, dm("finder", TS), &[]).await.status, 201);
    assert_eq!(app.nx("PROPPATCH", &tmp, br#"<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:"><D:remove><D:prop><D:foo/></D:prop></D:remove></D:propertyupdate>"#.to_vec(), &[]).await.status, 207);
    let dest = format!("http://nas.local:8080/nx2apple/{}/save.dmsync", title_up());
    assert_eq!(app.nx("MOVE", &tmp, vec![], &[("destination", &dest)]).await.status, 201);
    assert_eq!(app.nx("UNLOCK", &tmp, vec![], &[("lock-token", &l.hdr("lock-token"))]).await.status, 204);
}

#[tokio::test]
async fn groups_cache_and_head_changes_from_other_paths_are_followed() {
    // rollback / web upload also change what NX2Apple sees
    let (app, g) = on().await;
    let first = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(app.put_save(&g, &save("v2"), DEV_A).await.status, 200);
    let second = app.nx("GET", &url(), vec![], &[]).await;
    assert_ne!(first.body, second.body);
    let r = app.api("POST", &format!("/saves/{g}/{}/rollback?rev=1", t()), "web", vec![]).await;
    assert_eq!(r.status, 200);
    let third = app.nx("GET", &url(), vec![], &[]).await;
    assert_eq!(decoded_content(&third.body), dmsync_content(&files("v1"), &[]));
    // moving NX2Apple to another group switches the tree
    let g2 = app.admin("POST", "/groups", Some(serde_json::json!({"name":"other"}))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.set_nx2apple(Some(&g2)).await.status, 200);
    assert_eq!(app.nx("GET", &url(), vec![], &[]).await.status, 404, "other group has no such save");
    assert_eq!(app.nx("MKCOL", &format!("/{}", title_up()), vec![], &[]).await.status, 201);
    assert_eq!(app.nx("PUT", &url(), dm("into-g2", TS), &[]).await.status, 201);
    assert_eq!(app.heads(&g2).await.len(), 1);
    assert_eq!(app.heads(&g).await.len(), 1);
}

// ---------------------------------------------------------------- per-group folders, root scratch

#[tokio::test]
async fn mkcol_folders_are_per_group_and_old_flat_list_is_dropped() {
    let (app, g) = on().await;
    assert_eq!(app.nx("MKCOL", "/0100AAAAAAAA1000", vec![], &[]).await.status, 201);
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(app.data().join("nx2apple.json")).unwrap()).unwrap();
    assert_eq!(j["folders"][&g], serde_json::json!(["0100AAAAAAAA1000"]));
    // another group does not see it
    let g2 = app.group_of("switch-b", 2, "Other").await;
    assert_eq!(app.set_nx2apple(Some(&g2)).await.status, 200);
    let r = app.nx("PROPFIND", "/", vec![], &[]).await;
    assert_eq!(jksv_parse(&r.text()).len(), 1, "empty root for the other group");
    assert_eq!(app.nx("PROPFIND", "/0100AAAAAAAA1000/", vec![], &[]).await.status, 404);
    assert_eq!(app.nx("MKCOL", "/0100BBBBBBBB1000", vec![], &[]).await.status, 201);
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    assert_eq!(app.nx("PROPFIND", "/0100AAAAAAAA1000/", vec![], &[]).await.status, 207);
    assert_eq!(app.nx("PROPFIND", "/0100BBBBBBBB1000/", vec![], &[]).await.status, 404);
    // old flat format: dropped, belongs to no group
    let app = app.restart(Opts::default());
    std::fs::write(app.data().join("nx2apple.json"), br#"{"folders":["0100CCCCCCCC1000"]}"#).unwrap();
    let app = app.restart(Opts::default());
    assert_eq!(app.nx("PROPFIND", "/0100CCCCCCCC1000/", vec![], &[]).await.status, 404);
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(app.data().join("nx2apple.json")).unwrap()).unwrap();
    assert!(j["folders"].as_object().is_some_and(|o| o.is_empty()), "{j}");
}

#[tokio::test]
async fn finder_scratch_files_at_the_root() {
    let (app, _g) = on().await;
    for name in [".DS_Store", "._0100AAAAAAAA1000", "x.part", "y.tmp"] {
        let path = format!("/{}", enc(name));
        assert_eq!(app.nx("PROPFIND", &path, vec![], &[]).await.status, 404, "{name} before");
        assert_eq!(app.nx("LOCK", &path, vec![], &[]).await.status, 200, "{name} LOCK");
        assert_eq!(app.nx("PUT", &path, b"data".to_vec(), &[]).await.status, 201, "{name} PUT");
        assert_eq!(app.nx("PUT", &path, b"data2".to_vec(), &[]).await.status, 204, "{name} PUT again");
        assert_eq!(app.nx("PROPFIND", &path, vec![], &[]).await.status, 207, "{name} PROPFIND");
        assert_eq!(app.nx("GET", &path, vec![], &[]).await.text(), "data2");
        assert_eq!(app.nx("UNLOCK", &path, vec![], &[("lock-token", "<opaquelocktoken:x>")]).await.status, 204);
        let r = app.nx("PROPFIND", "/", vec![], &[]).await;
        assert!(jksv_parse(&r.text()).iter().any(|e| href_name(&e.0) == name), "{name} listed");
        assert_eq!(app.nx("DELETE", &path, vec![], &[]).await.status, 204, "{name} DELETE");
        assert_eq!(app.nx("DELETE", &path, vec![], &[]).await.status, 204, "{name} DELETE again is fine");
        assert_eq!(app.nx("GET", &path, vec![], &[]).await.status, 404);
    }
    // other root names stay refused; save.dmsync rules unchanged
    assert_eq!(app.nx("PUT", "/note.txt", b"x".to_vec(), &[]).await.status, 403);
    assert_eq!(app.nx("PUT", "/save.dmsync", dm("x", TS), &[]).await.status, 403);
    assert_eq!(app.nx("LOCK", "/note.txt", vec![], &[]).await.status, 404);
    // expiry after one hour like other scratch files
    assert_eq!(app.nx("PUT", "/.DS_Store", b"d".to_vec(), &[]).await.status, 201);
    app.st.admin().store.advance_clock(3601);
    assert_eq!(app.nx("GET", "/.DS_Store", vec![], &[]).await.status, 404);
}
