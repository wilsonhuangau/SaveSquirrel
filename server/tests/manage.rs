//! DESIGN 8.6 server API: activity, dmsync export, web upload, copy, admin lease clear,
//! trash, pinned revisions, diff, stats.
mod common;
use axum::http::Request;
use common::*;
use serde_json::{Value, json};

const DEV_A: &str = "switch-a";
const DEV_B: &str = "switch-b";
const TS: i64 = 1_764_000_000;

fn t() -> String {
    title_hex(TITLE)
}
fn zf(files: &[(&str, &[u8])]) -> Z {
    build_zip(TITLE, uid_bytes(1), files)
}
fn save(c: &str) -> Z {
    zf(&[("save.bin", c.as_bytes()), ("sub/m.txt", b"meta")])
}

async fn setup() -> (App, String) {
    let app = App::new();
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    (app, g)
}

async fn put_raw(app: &App, path: &str, body: Vec<u8>, extra: &[(&str, &str)]) -> Resp {
    let mut b = Request::builder().method("PUT").uri(format!("/api/v2{path}")).header("authorization", basic());
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    app.send(b, body).await
}

fn kinds(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap().to_string()).collect()
}

// ---------------------------------------------------------------- activity

#[tokio::test]
async fn activity_records_every_mutating_path() {
    let (app, g) = setup().await;
    let tid = t();
    // device uploads, a 409 and a 423
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &save("v2"), DEV_A).await.status, 200);
    let r = app.upload(&g, &tid, &save("stale"), 1, DEV_A).await;
    assert_eq!(r.status, 409);
    assert_eq!(app.api("POST", &format!("/saves/{g}/{tid}/lease"), DEV_B, vec![]).await.status, 200);
    assert_eq!(app.upload(&g, &tid, &save("blocked"), 2, DEV_A).await.status, 423);
    // admin lease clear
    assert_eq!(app.admin("DELETE", &format!("/saves/{g}/{tid}/lease"), None).await.status, 200);
    // JKSV upload
    let r = app.dav("PUT", &format!("/{}/Wilson%20-%202025.zip", tid.to_uppercase()), save("v3").bytes).await;
    assert_eq!(r.status, 201);
    // rollback, delete rev, pin, note
    assert_eq!(app.api("POST", &format!("/saves/{g}/{tid}/rollback?rev=1"), "web", vec![]).await.status, 200);
    assert_eq!(app.api("DELETE", &format!("/saves/{g}/{tid}/revs/2"), "", vec![]).await.status, 200);
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/1"), Some(json!({"pinned":true,"note":"keep me"}))).await.status, 200);
    // web upload
    assert_eq!(put_raw(&app, &format!("/saves/{g}/{tid}/upload"), save("web").bytes, &[]).await.status, 200);
    // NX2Apple
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    let r = app.nx("PUT", &format!("/{}/save.dmsync", tid.to_uppercase()), dmsync_bytes(TITLE, &[("save.bin", b"nx")], &[], TS, "iPhone"), &[]).await;
    assert_eq!(r.status, 201, "{}", r.text());
    // groups: create, rename, copy into it, move member, delete (after moving back)
    let g2 = app.admin("POST", "/groups", Some(json!({"name":"Second"}))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.admin("PUT", &format!("/groups/{g2}"), Some(json!({"name":"Second renamed"}))).await.status, 200);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g2}))).await.status, 200);
    let r = app.admin("PUT", "/profiles/map", Some(json!({"device":DEV_A,"uid":uid(1),"profile":g2,"carry":false}))).await;
    assert_eq!(r.status, 200);
    // delete the game in g2 (trash), then the now empty group g2 can't go (member) -> move back
    assert_eq!(app.admin("DELETE", &format!("/saves/{g2}/{tid}"), Some(json!({"confirm":tid}))).await.status, 200);
    let r = app.admin("PUT", "/profiles/map", Some(json!({"device":DEV_A,"uid":uid(1),"profile":g,"carry":false}))).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.admin("DELETE", &format!("/groups/{g2}"), None).await.status, 200);
    // pairing
    let code = app.admin("POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":"New Switch"})).unwrap()).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.admin("DELETE", "/devices/New%20Switch", None).await.status, 200);

    let ev = app.get("/activity?limit=500").await.json();
    let have = kinds(&ev);
    for k in [
        "upload", "refused", "lease_clear", "jksv_upload", "rollback", "delete_rev", "pin", "note", "web_upload", "nx2apple_config", "nx2apple_upload", "group_create", "group_rename",
        "copy", "member_move", "delete_game", "group_delete", "pair", "device_revoke",
    ] {
        assert!(have.iter().any(|x| x == k), "missing {k} in {have:?}");
    }
    assert_eq!(have.iter().filter(|k| *k == "refused").count(), 2, "one 409 and one 423");
    let details: Vec<String> = ev.as_array().unwrap().iter().filter(|e| e["kind"] == "refused").map(|e| e["detail"].as_str().unwrap().to_string()).collect();
    assert!(details.iter().any(|d| d.starts_with("409")) && details.iter().any(|d| d.starts_with("423")), "{details:?}");
    // every event has the documented fields; newest first
    let all = ev.as_array().unwrap();
    for e in all {
        for k in ["at", "kind", "device", "group", "title", "rev", "detail"] {
            assert!(e.get(k).is_some(), "{k} in {e}");
        }
    }
    assert!(all.windows(2).all(|w| w[0]["at"].as_i64() >= w[1]["at"].as_i64()));
    assert_eq!(all[0]["kind"], "device_revoke");
    let up = all.iter().rev().find(|e| e["kind"] == "upload").unwrap();
    assert_eq!((up["device"].as_str(), up["group"].as_str(), up["title"].as_str(), up["rev"].as_u64()), (Some(DEV_A), Some(g.as_str()), Some(tid.as_str()), Some(1)));
    let jk = all.iter().find(|e| e["kind"] == "jksv_upload").unwrap();
    assert_eq!(jk["device"], "jksv");
    // limit
    assert_eq!(app.get("/activity?limit=3").await.json().as_array().unwrap().len(), 3);
    // unchanged uploads and reads are not events
    let n = all.len();
    let head_zip = app.get(&format!("/saves/{g}/{tid}/data")).await.body.to_vec();
    let r = put_raw(&app, &format!("/saves/{g}/{tid}/upload"), head_zip, &[]).await; // identical to head -> unchanged
    assert_eq!(r.json()["unchanged"], true);
    app.get(&format!("/saves/{g}/{tid}")).await;
    assert_eq!(app.get("/activity?limit=500").await.json().as_array().unwrap().len(), n);
}

#[test]
fn activity_log_rotates_at_the_limit_and_keeps_one_old_file() {
    use savesync_server::activity::{Activity, Event};
    let d = tempfile::tempdir().unwrap();
    let a = Activity::with_max(d.path(), 2000);
    let ev = |i: i64| Event { at: i, kind: "upload".into(), device: "d".into(), group: "g".into(), title: "t".into(), rev: Some(i as u64), detail: "x".repeat(80) };
    for i in 0..60 {
        a.log(&ev(i));
    }
    assert!(d.path().join("activity.jsonl").exists());
    assert!(d.path().join("activity.jsonl.1").exists());
    assert!(std::fs::metadata(d.path().join("activity.jsonl")).unwrap().len() < 2400);
    for i in 60..200 {
        a.log(&ev(i));
    }
    // only one old file ever exists
    let n = std::fs::read_dir(d.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("activity")).count();
    assert_eq!(n, 2);
    let r = a.recent(1000);
    assert_eq!(r[0].at, 199, "newest first");
    assert!(r.len() < 200 && r.len() > 10, "oldest events were rotated away: {}", r.len());
    assert!(r.windows(2).all(|w| w[0].at == w[1].at + 1), "contiguous");
    assert_eq!(a.recent(5).len(), 5);
    // survives garbage lines
    std::fs::write(d.path().join("activity.jsonl"), b"not json\n").unwrap();
    assert!(a.recent(5).len() <= 5);
}

// ---------------------------------------------------------------- dmsync export, upload, copy

#[tokio::test]
async fn data_format_dmsync_of_head_and_of_a_revision() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &save("one"), DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &save("two"), DEV_A).await.status, 200);
    let head = app.get(&format!("/saves/{g}/{tid}/data?format=dmsync")).await;
    assert_eq!(head.status, 200);
    assert_eq!(&head.body[..8], b"DMSYNC1\n");
    assert_eq!(head.hdr("x-save-rev"), "2");
    assert!(head.hdr("content-disposition").contains("save.dmsync"));
    assert_eq!(head.hdr("content-length"), head.body.len().to_string());
    assert_eq!(decoded_content(&head.body), spec_content_hash(&[("save.bin", b"two"), ("sub/m.txt", b"meta")], &[]));
    let r1 = app.get(&format!("/saves/{g}/{tid}/data?format=dmsync&rev=1")).await;
    assert_eq!(r1.status, 200);
    assert_eq!(decoded_content(&r1.body), spec_content_hash(&[("save.bin", b"one"), ("sub/m.txt", b"meta")], &[]));
    // header device and title
    let ds = savesync_server::dmsync::decode(r1.body.to_vec(), 1 << 26).unwrap();
    assert_eq!(ds.header.title, tid.to_uppercase());
    assert_eq!(ds.header.device, "SaveSyncNX");
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/data?format=dmsync&rev=9")).await.status, 404);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/data?format=tar")).await.status, 400);
    // zip is still the default
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/data")).await.hdr("content-type"), "application/zip");
    // the lease rule applies to the head
    assert_eq!(app.api("POST", &format!("/saves/{g}/{tid}/lease"), DEV_B, vec![]).await.status, 200);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/data?format=dmsync")).await.status, 423);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/data?format=dmsync&rev=1")).await.status, 200);
}

#[tokio::test]
async fn web_upload_zip_and_dmsync_sniffed_by_magic() {
    let (app, g) = setup().await;
    let tid = t();
    let path = format!("/saves/{g}/{tid}/upload");
    // zip
    let r = put_raw(&app, &path, save("web1").bytes, &[]).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["rev"], 1);
    assert_eq!(r.json()["format"], "zip");
    let h = app.heads(&g).await.remove(0);
    assert_eq!(h["device"], "web");
    // identical: unchanged, no revision
    let r = put_raw(&app, &path, save("web1").bytes, &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["unchanged"], true);
    assert_eq!(app.history(&g, &tid).await.len(), 1);
    // dmsync (no force needed over a head from any device: force semantics)
    let dm = dmsync_bytes(TITLE, &[("save.bin", b"from-dm")], &["d"], TS, "iPad");
    let r = put_raw(&app, &path, dm, &[]).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["format"], "dmsync");
    let hist = app.history(&g, &tid).await;
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[1]["device"], "web");
    assert_eq!(hist[1]["note"], "dmsync (iPad)");
    assert_eq!(hist[1]["saved_at"], TS);
    assert_eq!(hist[1]["content"], spec_content_hash(&[("save.bin", b"from-dm")], &["d"]).as_str());
    // rejections
    assert_eq!(put_raw(&app, &path, b"hello world, not a save".to_vec(), &[]).await.status, 400);
    assert_eq!(put_raw(&app, &path, vec![], &[]).await.status, 400);
    assert_eq!(put_raw(&app, &path, build_zip_with(None, &[("a", b"1")], &[], true).bytes, &[]).await.status, 400, "zip without meta");
    let wrong = build_zip(0x0100_0000_0000_2000, uid_bytes(1), &[("a", b"1")]);
    assert_eq!(put_raw(&app, &path, wrong.bytes, &[]).await.status, 400, "other title");
    let other_dm = dmsync_bytes(0x0100_0000_0000_2000, &[("a", b"1")], &[], TS, "x");
    assert_eq!(put_raw(&app, &path, other_dm, &[]).await.status, 400);
    let mut corrupt = dmsync_bytes(TITLE, &[("a", b"1")], &[], TS, "x");
    corrupt[20] ^= 1;
    assert_eq!(put_raw(&app, &path, corrupt, &[]).await.status, 400);
    assert_eq!(put_raw(&app, &format!("/saves/nogroup/{tid}/upload"), save("x").bytes, &[]).await.status, 404);
    assert_eq!(app.history(&g, &tid).await.len(), 2);
    // lease: 423 unless forced
    assert_eq!(app.api("POST", &format!("/saves/{g}/{tid}/lease"), DEV_B, vec![]).await.status, 200);
    let r = put_raw(&app, &path, save("web2").bytes, &[]).await;
    assert_eq!(r.status, 423);
    assert_eq!(r.json()["device"], DEV_B);
    assert_eq!(put_raw(&app, &format!("{path}?force=1"), save("web2").bytes, &[]).await.status, 200);
    assert_eq!(app.history(&g, &tid).await.len(), 3);
    // the device token works too (same API auth) and no temp files are left
    assert_eq!(std::fs::read_dir(app.data().join("tmp")).unwrap().count(), 0);
}

#[tokio::test]
async fn copy_head_to_another_group() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &save("v2"), DEV_A).await.status, 200);
    let g2 = app.admin("POST", "/groups", Some(json!({"name":"Friends"}))).await.json()["id"].as_str().unwrap().to_string();
    let r = app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g2}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["rev"], 1);
    let head2 = app.heads(&g2).await.remove(0);
    assert_eq!(head2["device"], "web");
    assert_eq!(head2["content"], app.heads(&g).await.remove(0)["content"]);
    let hist = app.history(&g2, &tid).await;
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0]["note"].as_str().unwrap(), format!("\u{590d}\u{5236}\u{81ea} {}", app.heads(&g).await[0]["profile_name"].as_str().unwrap()));
    assert_eq!(app.history(&g, &tid).await.len(), 2, "source untouched");
    // again: unchanged; after the source changes: a new head in the target, previous kept
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g2}))).await.json()["unchanged"], true);
    assert_eq!(app.put_save(&g, &save("v3"), DEV_A).await.status, 200);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g2}))).await.json()["rev"], 2);
    assert_eq!(app.history(&g2, &tid).await.len(), 2);
    // errors
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g}))).await.status, 400);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":"nope"}))).await.status, 404);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/0100000000009999/copy"), Some(json!({"to_group":g2}))).await.status, 404);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({}))).await.status, 400);
    // a Switch holding the destination blocks the copy
    assert_eq!(app.api("POST", &format!("/saves/{g2}/{tid}/lease"), DEV_B, vec![]).await.status, 200);
    assert_eq!(app.put_save(&g, &save("v4"), DEV_A).await.status, 200);
    assert_eq!(app.admin("POST", &format!("/saves/{g}/{tid}/copy"), Some(json!({"to_group":g2}))).await.status, 423);
}

// ---------------------------------------------------------------- leases

#[tokio::test]
async fn admin_lease_clear_and_unchanged_device_behaviour() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    let lease = format!("/saves/{g}/{tid}/lease");
    assert_eq!(app.api("POST", &lease, DEV_B, vec![]).await.status, 200);
    // device-token DELETE of someone else's lease changes nothing (unchanged behaviour)
    assert_eq!(app.api("DELETE", &lease, DEV_A, vec![]).await.status, 200);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}")).await.json()["lease"]["device"], DEV_B);
    // and still needs X-Device
    assert_eq!(app.api("DELETE", &lease, "", vec![]).await.status, 400);
    // Basic auth clears any lease, no X-Device needed
    let r = app.admin("DELETE", &lease, None).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["cleared"], true);
    assert!(app.get(&format!("/saves/{g}/{tid}")).await.json().get("lease").is_none());
    assert_eq!(app.admin("DELETE", &lease, None).await.json()["cleared"], false, "nothing to clear");
    // the holder can still release its own with the device token
    assert_eq!(app.api("POST", &lease, DEV_B, vec![]).await.status, 200);
    assert_eq!(app.api("DELETE", &lease, DEV_B, vec![]).await.status, 200);
    assert!(app.get(&format!("/saves/{g}/{tid}")).await.json().get("lease").is_none());
    let k = kinds(&app.get("/activity?limit=50").await.json());
    assert_eq!(k.iter().filter(|k| *k == "lease_clear").count(), 1);
}

// ---------------------------------------------------------------- trash

#[tokio::test]
async fn delete_game_moves_to_trash_after_confirm_and_is_purged_after_30_days() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &save("v2"), DEV_A).await.status, 200);
    let path = format!("/saves/{g}/{tid}");
    // confirm must be the title id
    for body in [json!({}), json!({"confirm":""}), json!({"confirm":"Zelda"}), json!({"confirm":"0100000000009999"})] {
        let r = app.admin("DELETE", &path, Some(body)).await;
        assert_eq!(r.status, 400, "{}", r.text());
    }
    // device tokens cannot do it
    let b = Request::builder().method("DELETE").uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {TOKEN}"));
    assert_eq!(app.send(b, serde_json::to_vec(&json!({"confirm":tid})).unwrap()).await.status, 403);
    assert_eq!(app.heads(&g).await.len(), 1, "still there");
    assert_eq!(app.admin("DELETE", &format!("/saves/{g}/0100000000009999"), Some(json!({"confirm":"0100000000009999"}))).await.status, 404);
    // for real
    let r = app.admin("DELETE", &path, Some(json!({"confirm":tid}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(app.heads(&g).await.is_empty());
    assert_eq!(app.get(&path).await.status, 404);
    let trash = r.json()["trash"].as_str().unwrap().to_string();
    let moved = app.data().join(&trash);
    assert!(moved.join("meta.json").exists() && moved.join("r1.zip").exists() && moved.join("r2.zip").exists(), "{trash}");
    assert!(trash.starts_with("trash/") && trash.ends_with(&format!("{g}/{tid}")), "{trash}");
    // a new upload starts a fresh save
    assert_eq!(app.put_save(&g, &save("fresh"), DEV_A).await.status, 200);
    assert_eq!(app.history(&g, &tid).await[0]["rev"], 1);
    // deleting it again the same day does not clobber the first trash copy
    let r2 = app.admin("DELETE", &path, Some(json!({"confirm":tid}))).await;
    assert_eq!(r2.status, 200);
    assert_ne!(r2.json()["trash"], r.json()["trash"]);
    assert!(moved.exists());
    // purge: nothing happens at 29 days, gone after 31
    app.st.admin().store.advance_clock(29 * 86400);
    assert_eq!(app.st.admin().store.purge_trash(), 0);
    assert!(moved.exists());
    app.st.admin().store.advance_clock(2 * 86400);
    app.st.maintenance();
    assert!(!moved.exists());
    assert_eq!(std::fs::read_dir(app.data().join("trash")).unwrap().count(), 0);
}

#[tokio::test]
async fn trash_is_purged_on_startup() {
    let (app, g) = setup().await;
    let old = app.data().join("trash").join("2000-01-01").join(&g).join(t());
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("meta.json"), b"{}").unwrap();
    let recent = app.data().join("trash").join(chrono::Utc::now().format("%Y-%m-%d").to_string());
    std::fs::create_dir_all(&recent).unwrap();
    std::fs::create_dir_all(app.data().join("trash").join("not-a-date")).unwrap();
    let app = app.restart(Opts::default());
    assert!(!app.data().join("trash").join("2000-01-01").exists());
    assert!(recent.exists());
    assert!(app.data().join("trash").join("not-a-date").exists(), "unknown folders are left alone");
}

// ---------------------------------------------------------------- pinned revisions

#[tokio::test]
async fn pinned_revision_survives_retention_and_notes_can_be_edited() {
    let app = App::with(Opts { keep: 3, ..Opts::default() });
    let g = app.group_of(DEV_A, 1, "Wilson").await;
    let tid = t();
    for i in 1..=3 {
        assert_eq!(app.put_save(&g, &save(&format!("v{i}")), DEV_A).await.status, 200);
    }
    let rp = format!("/saves/{g}/{tid}/revs/1");
    let r = app.admin("PUT", &rp, Some(json!({"pinned":true}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["revision"]["pinned"], true);
    for i in 4..=9 {
        assert_eq!(app.put_save(&g, &save(&format!("v{i}")), DEV_A).await.status, 200);
    }
    let revs: Vec<u64> = app.history(&g, &tid).await.iter().map(|r| r["rev"].as_u64().unwrap()).collect();
    // the pinned revision counts toward KEEP but is never the one dropped
    assert_eq!(revs, vec![1, 8, 9]);
    assert!(app.data().join("saves").join(&g).join(&tid).join("r1.zip").exists());
    // history carries the flag, default false
    let hist = app.history(&g, &tid).await;
    assert_eq!(hist[0]["pinned"], true);
    assert_eq!(hist[1]["pinned"], false);
    // unpin: the next upload drops it
    assert_eq!(app.admin("PUT", &rp, Some(json!({"pinned":false}))).await.status, 200);
    assert_eq!(app.put_save(&g, &save("v10"), DEV_A).await.status, 200);
    assert!(!app.history(&g, &tid).await.iter().any(|r| r["rev"] == 1));
    assert!(!app.data().join("saves").join(&g).join(&tid).join("r1.zip").exists());
    // note edit, head included
    let head = app.history(&g, &tid).await.last().unwrap()["rev"].as_u64().unwrap();
    let r = app.admin("PUT", &format!("/saves/{g}/{tid}/revs/{head}"), Some(json!({"note":"  before the boss\n "}))).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["revision"]["note"], "before the boss");
    assert_eq!(app.history(&g, &tid).await.last().unwrap()["note"], "before the boss");
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/{head}"), Some(json!({"note":""}))).await.status, 200);
    assert!(app.history(&g, &tid).await.last().unwrap().get("note").is_none());
    // errors
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/999"), Some(json!({"pinned":true}))).await.status, 404);
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/{head}"), Some(json!({}))).await.status, 400);
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/{head}"), Some(json!({"pinned":"yes"}))).await.status, 400);
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/x"), Some(json!({"pinned":true}))).await.status, 400);
    // a pinned revision can still be deleted explicitly (the UI asks twice)
    let other = app.history(&g, &tid).await[0]["rev"].as_u64().unwrap();
    assert_eq!(app.admin("PUT", &format!("/saves/{g}/{tid}/revs/{other}"), Some(json!({"pinned":true}))).await.status, 200);
    assert_eq!(app.api("DELETE", &format!("/saves/{g}/{tid}/revs/{other}"), "", vec![]).await.status, 200);
}

#[tokio::test]
async fn meta_json_without_pinned_still_loads() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &save("v1"), DEV_A).await.status, 200);
    let p = app.data().join("saves").join(&g).join(&tid).join("meta.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    for r in v["history"].as_array_mut().unwrap() {
        r.as_object_mut().unwrap().remove("pinned");
    }
    std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
    let h = app.history(&g, &tid).await;
    assert_eq!(h[0]["pinned"], false);
    assert_eq!(app.put_save(&g, &save("v2"), DEV_A).await.status, 200);
}

// ---------------------------------------------------------------- diff

#[tokio::test]
async fn diff_lists_added_removed_changed_and_same() {
    let (app, g) = setup().await;
    let tid = t();
    assert_eq!(app.put_save(&g, &zf(&[("a.bin", b"same"), ("b.bin", b"old"), ("c/gone.txt", b"bye"), ("d.bin", b"xyz")]), DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &zf(&[("a.bin", b"same"), ("b.bin", b"new content"), ("e/new.txt", b"hi"), ("d.bin", b"xyz")]), DEV_A).await.status, 200);
    let r = app.get(&format!("/saves/{g}/{tid}/diff?a=1&b=2")).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["added"].as_array().unwrap().len(), 1);
    assert_eq!(j["added"][0]["path"], "e/new.txt");
    assert_eq!(j["added"][0]["size"], 2);
    assert_eq!(j["removed"].as_array().unwrap().len(), 1);
    assert_eq!(j["removed"][0]["path"], "c/gone.txt");
    assert_eq!(j["removed"][0]["size"], 3);
    assert_eq!(j["changed"].as_array().unwrap().len(), 1);
    assert_eq!(j["changed"][0]["path"], "b.bin");
    assert_eq!(j["changed"][0]["size_a"], 3);
    assert_eq!(j["changed"][0]["size_b"], 11);
    assert_ne!(j["changed"][0]["sha_a"], j["changed"][0]["sha_b"]);
    assert_eq!(j["same"], 2);
    // the meta file never shows up; b defaults to the head; reversed swaps added/removed
    assert!(!r.text().contains(".nx_save_meta"));
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/diff?a=1")).await.json(), j);
    let rev = app.get(&format!("/saves/{g}/{tid}/diff?a=2&b=1")).await.json();
    assert_eq!(rev["added"][0]["path"], "c/gone.txt");
    assert_eq!(rev["removed"][0]["path"], "e/new.txt");
    // same revision: everything is the same
    let same = app.get(&format!("/saves/{g}/{tid}/diff?a=2&b=2")).await.json();
    assert_eq!((same["added"].as_array().unwrap().len(), same["changed"].as_array().unwrap().len(), same["same"].as_u64()), (0, 0, Some(4)));
    // errors
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/diff")).await.status, 400);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/diff?a=1&b=9")).await.status, 404);
    assert_eq!(app.get(&format!("/saves/{g}/{tid}/diff?a=x")).await.status, 400);
    assert_eq!(app.get(&format!("/saves/{g}/0100000000009999/diff?a=1")).await.status, 404);
}

// ---------------------------------------------------------------- stats

#[tokio::test]
async fn stats_storage_per_group_and_title_and_device_online_state() {
    let (app, g) = setup().await;
    let tid = t();
    let other = 0x0100_0000_0000_1000u64;
    let z1 = save("v1");
    let z2 = save("v2");
    assert_eq!(app.put_save(&g, &z1, DEV_A).await.status, 200);
    assert_eq!(app.put_save(&g, &z2, DEV_A).await.status, 200);
    let z3 = build_zip(other, uid_bytes(1), &[("x", b"yy")]);
    assert_eq!(app.upload(&g, &title_hex(other), &z3, 0, DEV_A).await.status, 200);
    let g2 = app.admin("POST", "/groups", Some(json!({"name":"Empty"}))).await.json()["id"].as_str().unwrap().to_string();
    let s = app.get("/stats").await;
    assert_eq!(s.status, 200, "{}", s.text());
    let j = s.json();
    let want = (z1.bytes.len() + z2.bytes.len() + z3.bytes.len()) as u64;
    assert_eq!(j["total_size"], want);
    let groups = j["groups"].as_array().unwrap();
    let gj = groups.iter().find(|x| x["id"] == g.as_str()).unwrap();
    assert_eq!(gj["size"], want);
    let titles = gj["titles"].as_array().unwrap();
    assert_eq!(titles.len(), 2);
    let tj = titles.iter().find(|x| x["title"] == tid.as_str()).unwrap();
    assert_eq!(tj["size"], (z1.bytes.len() + z2.bytes.len()) as u64);
    assert_eq!(tj["revisions"], 2);
    assert_eq!(groups.iter().find(|x| x["id"] == g2.as_str()).unwrap()["size"], 0);

    // devices: paired console seen now = online; 5 minutes later = offline
    let code = app.admin("POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":"Living room"})).unwrap()).await;
    let tok = r.json()["token"].as_str().unwrap().to_string();
    let ping = app.send(Request::builder().uri("/api/v2/ping").header("authorization", format!("Bearer {tok}")), vec![]).await;
    assert_eq!(ping.status, 200);
    let devs = app.get("/stats").await.json()["devices"].clone();
    let living = devs.as_array().unwrap().iter().find(|d| d["device"] == "Living room").unwrap().clone();
    assert_eq!(living["online"], true);
    assert!(living["last_seen"].as_i64().unwrap() > 0);
    // a registered but unpaired console (master token) is listed, offline
    let sa = devs.as_array().unwrap().iter().find(|d| d["device"] == DEV_A).unwrap();
    assert_eq!(sa["online"], false);
    assert_eq!(sa["members"][0]["group"], g.as_str());
    app.st.admin().store.advance_clock(299);
    let l = app.get("/stats").await.json()["devices"].as_array().unwrap().iter().find(|d| d["device"] == "Living room").unwrap().clone();
    assert_eq!(l["online"], true, "299 s is still online");
    app.st.admin().store.advance_clock(2);
    let l = app.get("/stats").await.json()["devices"].as_array().unwrap().iter().find(|d| d["device"] == "Living room").unwrap().clone();
    assert_eq!(l["online"], false, "301 s is offline");
}
