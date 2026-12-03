mod common;
use axum::http::Request;
use common::*;
use savesync_server::store::{dav_file_name, nickname_from_filename};

const DEV_A: &str = "switch-a";
const TS: i64 = 1_764_000_000; // 2025-11-24 ...

fn t() -> String {
    title_hex(TITLE)
}
fn folder() -> String {
    t().to_uppercase()
}

fn save(content: &str) -> Z {
    build_zip(TITLE, uid_bytes(1), &[("save.bin", content.as_bytes()), ("sub/m.txt", b"meta")])
}

async fn up_at(app: &App, p: &str, z: &Z, base: u64, saved_at: i64) {
    let r = app.upload_raw(p, &t(), &z.bytes, &sha_hex(&z.bytes), &z.content, base, DEV_A, &[("x-saved-at", &saved_at.to_string())]).await;
    assert_eq!(r.status, 200, "{}", r.text());
}

/// profile "wilson" with revisions r1..rN (one zip per content string)
async fn seeded(contents: &[&str]) -> (App, String, Vec<Z>) {
    let app = App::new();
    let p = app.register(DEV_A, &[(&uid(1), "Wilson")]).await.remove(0);
    app.put_json(&format!("/profiles/{p}"), serde_json::json!({"name":"Wilson"})).await;
    let mut zs = vec![];
    for (i, c) in contents.iter().enumerate() {
        let z = save(c);
        up_at(&app, &p, &z, i as u64, TS + (i as i64) * 60).await;
        zs.push(z);
    }
    (app, p, zs)
}

async fn names(app: &App, path: &str) -> Vec<String> {
    let r = app.dav("PROPFIND", path, vec![]).await;
    assert_eq!(r.status, 207, "{} {}", path, r.text());
    jksv_parse(&r.text()).iter().skip(1).map(|e| href_name(&e.0)).collect()
}

// ---------------------------------------------------------------- listing

#[tokio::test]
async fn propfind_satisfies_jksv_parser_and_hrefs_are_fetchable() {
    let (app, _p, zs) = seeded(&["one", "two", "three"]).await;

    // root: Depth 1 -> self + one folder (uppercase title id)
    let r = app.dav("PROPFIND", "/", vec![]).await;
    assert_eq!(r.status, 207);
    let xml = r.text();
    // literal tag shapes JKSV's parser looks for
    for tag in ["<D:response>", "<D:href>", "<D:propstat>", "<D:prop>", "<D:resourcetype>"] {
        assert!(xml.contains(tag), "missing {tag} in {xml}");
    }
    let root = jksv_parse(&xml);
    assert_eq!(root.len(), 2, "{xml}");
    assert!(root[0].1 && root[0].0.starts_with("/dav"), "first entry is the collection itself: {:?}", root[0]);
    assert_eq!(root[1].0, format!("/dav/{}/", folder()));
    assert!(root[1].1);

    // title folder: every revision of every profile as a file
    let r = app.dav("PROPFIND", &format!("/{}/", folder()), vec![]).await;
    assert_eq!(r.status, 207);
    let xml = r.text();
    assert!(xml.contains("<D:getcontentlength>"), "{xml}");
    let list = jksv_parse(&xml);
    assert_eq!(list.len(), 4);
    let files: Vec<_> = list.iter().filter(|e| !e.1).collect();
    assert_eq!(files.len(), 3);
    let mut seen = vec![];
    for (href, _, len) in &files {
        // JKSV: url = origin + href. The href must carry the whole path and be directly GETtable
        assert!(href.starts_with(&format!("/dav/{}/", folder())), "{href}");
        let name = href_name(href);
        let r = send_to(app.router.clone(), Request::builder().uri(href.as_str()).header("authorization", basic()), vec![]).await;
        assert_eq!(r.status, 200, "GET {href}");
        assert_eq!(r.body.len() as u64, len.unwrap());
        let rev: u64 = name.rsplit_once(" r").unwrap().1.trim_end_matches(".zip").parse().unwrap();
        assert_eq!(r.body.to_vec(), zs[rev as usize - 1].bytes, "exact zip of r{rev}");
        assert_eq!(name, dav_file_name("Wilson", TS + (rev as i64 - 1) * 60, rev));
        seen.push(rev);
    }
    seen.sort();
    assert_eq!(seen, vec![1, 2, 3]);
    // file names: "<profile name> - <YYYY.MM.DD @ HH.MM.SS> r<rev>.zip", nothing forbidden
    for n in names(&app, &format!("/{}/", folder())).await {
        assert!(name_ok(&n), "{n}");
        assert!(!n.contains('/') && !n.contains(':'));
    }
    // depth 0 on a file; unknown folder/file 404; lowercase hex id also resolves
    let first = href_name(&files[0].0);
    let r = app.dav("PROPFIND", &format!("/{}/{}", folder(), enc(&first)), vec![]).await;
    assert_eq!(r.status, 207);
    assert_eq!(app.dav("PROPFIND", "/NOPE/", vec![]).await.status, 404);
    assert_eq!(app.dav("PROPFIND", &format!("/{}/nope.zip", folder()), vec![]).await.status, 404);
    assert_eq!(app.dav("GET", &format!("/{}/nope.zip", folder()), vec![]).await.status, 404);
    assert_eq!(names(&app, &format!("/{}/", t())).await.len(), 3, "lowercase id works too");
    // OPTIONS advertises DAV
    let r = app.dav("OPTIONS", "/", vec![]).await;
    assert!(r.status.is_success());
    assert!(!r.hdr("dav").is_empty());
}

fn name_ok(n: &str) -> bool {
    // "<name> - YYYY.MM.DD @ HH.MM.SS rN.zip"
    let Some((_, rest)) = n.split_once(" - ") else { return false };
    let b: Vec<char> = rest.chars().collect();
    let pat = "dddd.dd.dd @ dd.dd.dd r";
    if b.len() < pat.len() + 5 {
        return false;
    }
    for (c, p) in b.iter().zip(pat.chars()) {
        let ok = if p == 'd' { c.is_ascii_digit() } else { *c == p };
        if !ok {
            return false;
        }
    }
    n.ends_with(".zip") && b[pat.len()].is_ascii_digit()
}

#[tokio::test]
async fn listing_spans_profiles_and_names_follow_profile_names() {
    let (app, _p, _zs) = seeded(&["one"]).await;
    let q = app.register("switch-b", &[(&uid(5), "Mallory")]).await.remove(0);
    app.put_json(&format!("/profiles/{q}"), serde_json::json!({"name":"Mallory"})).await;
    let z = build_zip(TITLE, uid_bytes(5), &[("other.bin", b"zzz")]);
    up_at(&app, &q, &z, 0, TS + 5).await;
    let n = names(&app, &format!("/{}/", folder())).await;
    assert_eq!(n.len(), 2);
    assert!(n.iter().any(|x| x.starts_with("Wilson - ")) && n.iter().any(|x| x.starts_with("Mallory - ")), "{n:?}");
    // renaming a profile renames its files; forbidden characters are replaced
    app.put_json(&format!("/profiles/{q}"), serde_json::json!({"name":"Mal/lory: x"})).await;
    let n = names(&app, &format!("/{}/", folder())).await;
    assert!(n.iter().any(|x| x.starts_with("Mal_lory_ x - ")), "{n:?}");
}

#[tokio::test]
async fn ascii_safe_title_name_folder_but_not_for_chinese() {
    let (app, p, _) = seeded(&[]).await;
    let z = save("x");
    let r = app.upload_raw(&p, &t(), &z.bytes, &sha_hex(&z.bytes), &z.content, 0, DEV_A, &[("x-title-name", "Super%20Mario%3A%20Odyssey%E2%84%A2")]).await;
    assert_eq!(r.status, 200);
    // non-ASCII name: only the id folder
    assert_eq!(names(&app, "/").await, vec![folder()]);
    app.put_json(&format!("/titles/{}", t()), serde_json::json!({"name":"Super Mario: Odyssey"})).await;
    let n = names(&app, "/").await;
    assert!(n.contains(&folder()) && n.contains(&"Super Mario Odyssey".to_string()), "{n:?}");
    assert_eq!(names(&app, "/Super%20Mario%20Odyssey/").await.len(), 1);
    app.put_json(&format!("/titles/{}", t()), serde_json::json!({"name":"超级马力欧"})).await;
    assert_eq!(names(&app, "/").await, vec![folder()]);
}

// ---------------------------------------------------------------- ingest (JKSV PUT)

#[tokio::test]
async fn jksv_put_becomes_new_head_for_the_mapped_profile() {
    let (app, p, zs) = seeded(&["server-head"]).await;
    // JKSV on another console: uid known from device A's registration (uid 1) but a different nickname in the file name
    let mut m = default_meta(TITLE, uid_bytes(1));
    m.timestamp = 5;
    let z = build_zip_with(Some(&m), &[("save.bin", b"from jksv"), ("sub/m.txt", b"meta")], &[], true);
    let r = app.dav("PUT", &format!("/{}/{}", folder(), enc("whoever - 2026.11.25 @ 15.40.00.zip")), z.bytes.clone()).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let heads = app.get("/saves").await.json();
    assert_eq!(heads.as_array().unwrap().len(), 1, "same profile via uid mapping: {heads}");
    let h = &heads[0];
    assert_eq!((h["profile"].as_str(), h["rev"].as_u64(), h["device"].as_str()), (Some(p.as_str()), Some(2), Some("jksv")));
    assert_eq!(h["content"], z.content);
    assert_eq!(h["zip_sha"], sha_hex(&z.bytes));
    // the previous head stays in history
    let d = app.get(&format!("/saves/{p}/{}/data?rev=1", t())).await;
    assert_eq!(d.body.to_vec(), zs[0].bytes);
    // and the zip is what the consoles download as head
    let d = app.get(&format!("/saves/{p}/{}/data", t())).await;
    assert_eq!(d.body.to_vec(), z.bytes);
    assert_eq!(d.hdr("x-save-content"), z.content);
    // the folder now lists both
    assert_eq!(names(&app, &format!("/{}/", folder())).await.len(), 2);
    // identical content again: still 201, no new revision
    let r = app.dav("PUT", &format!("/{}/{}", folder(), enc("whoever - 2026.11.25 @ 15.41.00.zip")), z.bytes.clone()).await;
    assert_eq!(r.status, 201);
    assert_eq!(app.get(&format!("/saves/{p}/{}", t())).await.json()["rev"], 2);
}

async fn put_jksv(app: &App, name: &str, uidn: u8, content: &[u8]) {
    let z = build_zip(TITLE, uid_bytes(uidn), &[("a.bin", content)]);
    let r = app.dav("PUT", &format!("/{}/{}", folder(), enc(name)), z.bytes.clone()).await;
    assert_eq!(r.status, 201, "{}", r.text());
}

fn head_groups(heads: &serde_json::Value) -> Vec<String> {
    let mut v: Vec<String> = heads.as_array().unwrap().iter().map(|h| h["profile"].as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn jksv_mapping_order_uid_then_unique_nickname_then_jksv_group() {
    let app = App::new();
    let a = app.register(DEV_A, &[(&uid(1), "Wilson")]).await.remove(0);
    let b = app.register("switch-b", &[(&uid(2), "Mallory")]).await.remove(0);
    // 1. uid known (any member) wins over the file-name nickname
    put_jksv(&app, "Mallory - 2026.11.25 @ 15.40.00.zip", 1, b"1").await;
    let heads = app.get("/saves").await.json();
    assert_eq!(head_groups(&heads), vec![a.clone()]);
    // 2. uid unknown, the nickname matches exactly one member -> that member's group
    put_jksv(&app, " mallory  - 2026.11.25 @ 15.41.00.zip", 0x42, b"2").await;
    let heads = app.get("/saves").await.json();
    assert_eq!(head_groups(&heads).len(), 2);
    assert!(heads.as_array().unwrap().iter().any(|h| h["profile"] == b && h["device"] == "jksv"), "{heads}");
    // 3. a nickname shared by two members is ambiguous -> group jksv
    app.register("switch-c", &[(&uid(3), "Wilson")]).await;
    let z = build_zip(0x0100000000002000, uid_bytes(0x50), &[("a.bin", b"3")]);
    let r = app.dav("PUT", &format!("/{}/{}", folder(), enc("Wilson - 2026.11.25 @ 15.42.00.zip")), z.bytes.clone()).await;
    assert_eq!(r.status, 201);
    let heads = app.get("/saves").await.json();
    let h = heads.as_array().unwrap().iter().find(|h| h["title"] == title_hex(0x0100000000002000)).unwrap();
    assert_eq!(h["profile"], "jksv");
    assert_eq!(h["profile_name"], "JKSV \u{4e0a}\u{4f20}");
    // 4. unknown uid, no usable nickname -> jksv too; the group is created once
    put_jksv(&app, "nodate.zip", 0x77, b"4").await;
    let gs = app.send(Request::builder().uri("/api/v2/groups").header("authorization", basic()), vec![]).await.json();
    assert_eq!(gs.as_array().unwrap().iter().filter(|g| g["id"] == "jksv").count(), 1);
    // JKSV never creates console members
    assert!(gs.as_array().unwrap().iter().all(|g| g["members"].as_array().unwrap().iter().all(|m| m["device"] != "jksv")));
}

#[tokio::test]
async fn jksv_put_title_comes_from_meta_not_folder() {
    let app = App::new();
    let other = 0x0100000000002000u64;
    let z = build_zip(other, uid_bytes(1), &[("a", b"1")]);
    // uploaded into the folder of a different title id: the meta wins
    let r = app.dav("PUT", &format!("/{}/{}", folder(), enc("Wilson - 2026.01.01 @ 00.00.00.zip")), z.bytes.clone()).await;
    assert_eq!(r.status, 201);
    let heads = app.get("/saves").await.json();
    assert_eq!(heads[0]["title"], title_hex(other));
}

#[tokio::test]
async fn jksv_put_rejections() {
    let app = App::with(Opts { max_bytes: 4096, ..Opts::default() });
    let path = |n: &str| format!("/{}/{}", folder(), enc(n));
    // zip without meta
    let nometa = build_zip_with(None, &[("a", b"1")], &[], true);
    assert_eq!(app.dav("PUT", &path("x - 2026.01.01 @ 00.00.00.zip"), nometa.bytes).await.status, 415);
    // not a zip but named .zip
    assert_eq!(app.dav("PUT", &path("x.zip"), b"garbage".to_vec()).await.status, 415);
    // not a .zip
    let ok = save("ok");
    assert_eq!(app.dav("PUT", &path("notes.txt"), ok.bytes.clone()).await.status, 415);
    assert_eq!(app.dav("PUT", &path("nozip"), ok.bytes.clone()).await.status, 415);
    // unsafe entry names
    let evil = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("../evil", b"x")], &[], true);
    assert_eq!(app.dav("PUT", &path("x.zip"), evil.bytes).await.status, 415);
    // too big
    let big = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("big", &vec![9u8; 6000])], &[], false);
    assert_eq!(app.dav("PUT", &path("x.zip"), big.bytes).await.status, 413);
    // PUT at the root or too deep
    assert_eq!(app.dav("PUT", "/x.zip", ok.bytes.clone()).await.status, 403);
    assert_eq!(app.dav("PUT", &format!("/{}/sub/x.zip", folder()), ok.bytes.clone()).await.status, 403);
    // nothing stored, no stray tmp files
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(app.data().join("tmp")).unwrap().count(), 0);
    // a good one works
    assert_eq!(app.dav("PUT", &path("x.zip"), ok.bytes).await.status, 201);
}

// ---------------------------------------------------------------- folders, aliases

#[tokio::test]
async fn mkcol_pending_alias_then_put_makes_it_an_alias() {
    let (app, _p, _) = seeded(&["one"]).await;
    // unknown name -> pending alias folder, empty
    assert_eq!(app.dav("MKCOL", "/Super%20Mario%20Odyssey/", vec![]).await.status, 201);
    assert!(names(&app, "/").await.contains(&"Super Mario Odyssey".to_string()));
    assert!(names(&app, "/Super%20Mario%20Odyssey/").await.is_empty());
    // exists already -> 405 (RFC 4918)
    assert_eq!(app.dav("MKCOL", "/Super%20Mario%20Odyssey/", vec![]).await.status, 405);
    assert_eq!(app.dav("MKCOL", &format!("/{}/", folder()), vec![]).await.status, 405);
    // JKSV then uploads into it: the folder becomes an alias of the title from the meta
    let z = save("jksv one");
    let r = app.dav("PUT", "/Super%20Mario%20Odyssey/Wilson%20-%202026.11.25%20%40%2015.40.00.zip", z.bytes.clone()).await;
    assert_eq!(r.status, 201, "{}", r.text());
    let a = names(&app, "/Super%20Mario%20Odyssey/").await;
    let b = names(&app, &format!("/{}/", folder())).await;
    assert_eq!(a.len(), 2);
    let (mut a, mut b) = (a, b);
    a.sort();
    b.sort();
    assert_eq!(a, b, "alias and uppercase folder show the same revisions");
    // alias persisted (restart) and still resolves
    let app = app.restart(Opts::default());
    assert_eq!(names(&app, "/Super%20Mario%20Odyssey/").await.len(), 2);
    assert!(names(&app, "/").await.contains(&"Super Mario Odyssey".to_string()));
    // the title got a name from the folder
    assert_eq!(app.get("/saves").await.json()[0]["title_name"], "Super Mario Odyssey");
    // file in an alias folder can be fetched through both
    let n = &a[0];
    let r = app.dav("GET", &format!("/Super%20Mario%20Odyssey/{}", enc(n)), vec![]).await;
    assert_eq!(r.status, 200);
    let r = app.dav("GET", &format!("/{}/{}", folder(), enc(n)), vec![]).await;
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn pending_uppercase_id_folder_and_new_title_via_put() {
    let app = App::new();
    // JKSV with "use title IDs" creates the folder first (nothing there yet)
    assert_eq!(app.dav("MKCOL", &format!("/{}/", folder()), vec![]).await.status, 201);
    assert_eq!(names(&app, &format!("/{}/", folder())).await.len(), 0);
    let z = save("first");
    assert_eq!(app.dav("PUT", &format!("/{}/{}", folder(), enc("Wilson - 2026.11.25 @ 15.40.00.zip")), z.bytes).await.status, 201);
    assert_eq!(names(&app, &format!("/{}/", folder())).await.len(), 1);
    let root = names(&app, "/").await;
    assert_eq!(root, vec![folder()], "pending marker is consumed, no duplicate folder");
}

#[tokio::test]
async fn forbidden_operations() {
    let (app, p, _zs) = seeded(&["one", "two"]).await;
    let list = names(&app, &format!("/{}/", folder())).await;
    let rev_of = |n: &String| -> u64 { n.rsplit_once(" r").unwrap().1.trim_end_matches(".zip").parse().unwrap() };
    let head = list.iter().find(|n| rev_of(n) == 2).unwrap().clone();
    let old = list.iter().find(|n| rev_of(n) == 1).unwrap().clone();
    let fp = |n: &str| format!("/{}/{}", folder(), enc(n));

    // DELETE head -> 403, still there
    assert_eq!(app.dav("DELETE", &fp(&head), vec![]).await.status, 403);
    assert_eq!(names(&app, &format!("/{}/", folder())).await.len(), 2);
    // DELETE folder / root -> 403
    assert_eq!(app.dav("DELETE", &format!("/{}/", folder()), vec![]).await.status, 403);
    assert_eq!(app.dav("DELETE", "/", vec![]).await.status, 403);
    assert_eq!(app.dav("DELETE", "/Unknown/", vec![]).await.status, 404);
    // MOVE / COPY -> 403
    let mv = Request::builder().method("MOVE").uri(format!("/dav{}", fp(&old))).header("authorization", basic()).header("destination", format!("http://localhost/dav{}", fp("renamed.zip")));
    assert_eq!(app.send(mv, vec![]).await.status, 403);
    let cp = Request::builder().method("COPY").uri(format!("/dav{}", fp(&old))).header("authorization", basic()).header("destination", format!("http://localhost/dav{}", fp("copy.zip")));
    assert_eq!(app.send(cp, vec![]).await.status, 403);
    assert_eq!(names(&app, &format!("/{}/", folder())).await.len(), 2);
    // MKCOL inside a title folder / root -> 403 / 405
    assert_eq!(app.dav("MKCOL", &format!("/{}/sub/", folder()), vec![]).await.status, 403);
    assert_eq!(app.dav("MKCOL", "/", vec![]).await.status, 405);
    // PROPPATCH / LOCK are not offered
    assert_eq!(app.dav("PROPPATCH", &fp(&old), vec![]).await.status, 403);
    assert_eq!(app.dav("LOCK", &fp(&old), vec![]).await.status, 405);
    // DELETE a non-head file -> 204 and gone everywhere
    assert_eq!(app.dav("DELETE", &fp(&old), vec![]).await.status, 204);
    assert_eq!(names(&app, &format!("/{}/", folder())).await, vec![head.clone()]);
    assert_eq!(app.get(&format!("/saves/{p}/{}", t())).await.json()["history"].as_array().unwrap().len(), 1);
    assert_eq!(app.get(&format!("/saves/{p}/{}/data?rev=1", t())).await.status, 404);
    assert_eq!(app.dav("DELETE", &fp(&old), vec![]).await.status, 404);
    // the head survives
    assert_eq!(app.dav("GET", &fp(&head), vec![]).await.status, 200);
}

#[tokio::test]
async fn dav_get_supports_head_and_range() {
    let (app, _p, zs) = seeded(&["range me"]).await;
    let n = names(&app, &format!("/{}/", folder())).await.remove(0);
    let path = format!("/dav/{}/{}", folder(), enc(&n));
    let r = send_to(app.router.clone(), Request::builder().method("HEAD").uri(&path).header("authorization", basic()), vec![]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.hdr("content-length"), zs[0].bytes.len().to_string());
    let r = send_to(app.router.clone(), Request::builder().uri(&path).header("authorization", basic()).header("range", "bytes=2-9"), vec![]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.body.to_vec(), zs[0].bytes[2..10].to_vec());
}

// ---------------------------------------------------------------- integration with the sync API

#[tokio::test]
async fn jksv_upload_then_console_sees_new_head_and_can_restore() {
    let (app, p, _) = seeded(&["console 1"]).await;
    // console base = r1; JKSV user uploads a zip -> r2 by "jksv"; the console's next upload on base 1 conflicts
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("save.bin", b"edited in jksv")], &[], true);
    assert_eq!(app.dav("PUT", &format!("/{}/{}", folder(), enc("Wilson - 2026.11.25 @ 15.40.00.zip")), z.bytes.clone()).await.status, 201);
    let list = app.get(&format!("/saves?profile={p}")).await.json();
    assert_eq!((list[0]["rev"].as_u64(), list[0]["device"].as_str()), (Some(2), Some("jksv")));
    let stale = save("console edit");
    let r = app.upload(&p, &t(), &stale, 1, DEV_A).await;
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["device"], "jksv");
    // the zip the console downloads is restorable by JKSV: meta first-class + files at the root
    let d = app.get(&format!("/saves/{p}/{}/data", t())).await;
    let mut za = zip::ZipArchive::new(std::io::Cursor::new(d.body.to_vec())).unwrap();
    let mut names: Vec<String> = (0..za.len()).map(|i| za.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, vec![".nx_save_meta.bin", "save.bin"]);
    let mut meta = vec![];
    std::io::Read::read_to_end(&mut za.by_name(".nx_save_meta.bin").unwrap(), &mut meta).unwrap();
    assert_eq!(meta.len(), 86);
}

#[test]
fn nickname_prefix_of_file_names() {
    assert_eq!(nickname_from_filename("Wilson - 2026.11.25 @ 15.40.00.zip"), "Wilson");
    assert_eq!(nickname_from_filename("Wilson - 2026.11.25 @ 15.40.00 r3.zip"), "Wilson");
    assert_eq!(nickname_from_filename("A - B - 2026.11.25 @ 15.40.00.zip"), "A - B");
    assert_eq!(nickname_from_filename("backup.zip"), "");
    assert_eq!(nickname_from_filename(" - x.zip"), "");
}
