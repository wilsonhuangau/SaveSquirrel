mod common;
use axum::http::Request;
use common::*;
use serde_json::json;

const DEV_A: &str = "switch-a";
const DEV_B: &str = "switch-b";

fn t() -> String {
    title_hex(TITLE)
}

/// registers "Wilson" on DEV_A and returns (profile, uid)
async fn setup(app: &App) -> String {
    app.register(DEV_A, &[(&uid(1), "Wilson")]).await.remove(0)
}

fn save(content: &str) -> Z {
    build_zip(TITLE, uid_bytes(1), &[("save.bin", content.as_bytes()), ("sub/m.txt", b"meta")])
}

// ---------------------------------------------------------------- auth

#[tokio::test]
async fn auth_rules() {
    let app = App::new();
    let no = app.send(Request::builder().uri("/api/v2/ping"), vec![]).await;
    assert_eq!(no.status, 401);
    let bad = app.send(Request::builder().uri("/api/v2/ping").header("authorization", "Bearer nope"), vec![]).await;
    assert_eq!(bad.status, 401);
    let bad_len = app.send(Request::builder().uri("/api/v2/ping").header("authorization", format!("Bearer {TOKEN}x")), vec![]).await;
    assert_eq!(bad_len.status, 401);
    let ok = app.get("/ping").await;
    assert_eq!(ok.status, 200);
    let j = ok.json();
    assert_eq!(j["ok"], true);
    assert!(j["version"].is_string() && j["time"].as_i64().unwrap() > 1_600_000_000);
    // Basic works for the API too
    let basic_ok = app.send(Request::builder().uri("/api/v2/ping").header("authorization", basic()), vec![]).await;
    assert_eq!(basic_ok.status, 200);
    use base64::Engine;
    let wrong = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:wrong"));
    let r = app.send(Request::builder().uri("/api/v2/ping").header("authorization", format!("Basic {wrong}")), vec![]).await;
    assert_eq!(r.status, 401);
    // a Bearer header with a wrong token must not fall back to Basic
    let r = app.send(Request::builder().uri("/api/v2/ping").header("authorization", "Bearer x"), vec![]).await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn ui_is_public_dav_is_basic_only() {
    let app = App::new();
    // the UI is a static page that shows the login form; data needs a login
    let r = app.send(Request::builder().uri("/"), vec![]).await;
    assert_eq!(r.status, 200);
    assert!(r.hdr("content-security-policy").contains("default-src 'self'"));
    assert!(r.text().contains("app.js"));
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/"), vec![]).await;
    assert_eq!(r.status, 401);
    assert!(r.hdr("www-authenticate").starts_with("Basic"));
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/").header("authorization", format!("Bearer {TOKEN}")), vec![]).await;
    assert_eq!(r.status, 401, "device token must not open WebDAV");
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/").header("authorization", basic()).header("depth", "1"), vec![]).await;
    assert_eq!(r.status, 207);
    let r = app.send(Request::builder().uri("/nothing").header("authorization", basic()), vec![]).await;
    assert_eq!(r.status, 404);
    let r = app.send(Request::builder().uri("/api/v1/ping").header("authorization", format!("Bearer {TOKEN}")), vec![]).await;
    assert_eq!(r.status, 404, "v1 is gone");
}

#[tokio::test]
async fn no_password_means_no_env_login() {
    let app = App::with(Opts { pass: "", ..Opts::default() });
    assert_eq!(app.get("/ping").await.status, 200);
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/").header("authorization", basic()), vec![]).await;
    assert_eq!(r.status, 401);
    // empty password must not match Basic with an empty password either
    use base64::Engine;
    let e = base64::engine::general_purpose::STANDARD.encode("admin:");
    let r = app.send(Request::builder().uri("/api/v2/ping").header("authorization", format!("Basic {e}")), vec![]).await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn path_params_are_validated_strictly() {
    let app = App::new();
    let p = setup(&app).await;
    let ok_title = t();
    for (path, why) in [
        (format!("/saves/WILSON/{ok_title}"), "uppercase profile"),
        (format!("/saves/{}/{ok_title}", "a".repeat(33)), "profile too long"),
        (format!("/saves/wil%20son/{ok_title}"), "encoded space"),
        (format!("/saves/{p}/{}", ok_title.to_uppercase()), "uppercase title"),
        (format!("/saves/{p}/{}", &ok_title[..15]), "short title"),
        (format!("/saves/{p}/{ok_title}0"), "long title"),
        (format!("/saves/{p}/zzzzzzzzzzzzzzzz"), "non hex title"),
        (format!("/saves/..%2f{p}/{ok_title}"), "traversal"),
        (format!("/saves/{p}/{ok_title}/data?rev=abc"), "bad rev"),
    ] {
        let r = app.get(&path).await;
        assert_eq!(r.status, 400, "{why}: {path} -> {}", r.text());
    }
    // PUT / lease / rollback / delete validate too
    let r = app.api("POST", &format!("/saves/BAD/{ok_title}/lease"), DEV_A, vec![]).await;
    assert_eq!(r.status, 400);
    let r = app.api("DELETE", &format!("/saves/{p}/{ok_title}/revs/x"), DEV_A, vec![]).await;
    assert_eq!(r.status, 400);
    let r = app.api("PUT", "/titles/XYZ", DEV_A, b"{\"name\":\"x\"}".to_vec()).await;
    assert_eq!(r.status, 400);
    // bad uid in register / map
    let r = app.post_json("/devices/register", json!({"device":DEV_A,"users":[{"uid":"abc","nickname":"x"}]})).await;
    assert_eq!(r.status, 400);
    let r = app.put_json("/profiles/map", json!({"device":DEV_A,"uid":"12","profile":"x"})).await;
    assert_eq!(r.status, 400);
    // unknown endpoint / wrong method
    assert_eq!(app.get("/nope").await.status, 404);
    assert_eq!(app.api("DELETE", "/ping", "", vec![]).await.status, 405);
    // well formed but nonexistent save
    assert_eq!(app.get(&format!("/saves/{p}/{ok_title}")).await.status, 404);
    assert_eq!(app.get(&format!("/saves/{p}/{ok_title}/data")).await.status, 404);
}

// ---------------------------------------------------------------- groups

fn valid(s: &str) -> bool {
    savesync_server::store::valid_slug(s)
}

async fn pair_start(app: &App, body: serde_json::Value) -> Resp {
    app.send(Request::builder().method("POST").uri("/api/v2/pair/start").header("authorization", basic()), serde_json::to_vec(&body).unwrap()).await
}
async fn pair_redeem(app: &App, code: &str, device: &str) -> String {
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":device})).unwrap()).await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["token"].as_str().unwrap().to_string()
}
async fn basic_json(app: &App, m: &str, path: &str, body: serde_json::Value) -> Resp {
    app.send(Request::builder().method(m).uri(format!("/api/v2{path}")).header("authorization", basic()), serde_json::to_vec(&body).unwrap()).await
}
async fn groups(app: &App) -> serde_json::Value {
    let r = basic_json(app, "GET", "/groups", json!(null)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

#[tokio::test]
async fn new_members_get_their_own_group_and_nicknames_do_not_match() {
    let app = App::new();
    let a = app.register(DEV_A, &[(&uid(1), "Wilson"), (&uid(2), "Guest 1")]).await;
    let b = app.register(DEV_B, &[(&uid(9), "  wilson ")]).await;
    assert_ne!(a[0], a[1]);
    assert_ne!(b[0], a[0], "same nickname on another console does not share");
    for g in a.iter().chain(b.iter()) {
        assert!(valid(g) && g.starts_with("g-") && g.len() == 10, "{g}");
    }
    // the register response shape is unchanged
    let r = app.post_json("/devices/register", json!({"device":DEV_A,"users":[{"uid":uid(1),"nickname":"Wilson"}]})).await.json();
    assert_eq!(r["map"][0]["profile"], a[0]);
    assert_eq!(r["map"][0]["name"], format!("{DEV_A} \u{b7} Wilson"));
    // stable on re-register, even with another nickname
    assert_eq!(app.register(DEV_A, &[(&uid(1), "Other")]).await[0], a[0]);
    // empty nickname -> user-<8 hex>
    let e = app.register(DEV_A, &[(&uid(3), "")]).await;
    let gs = groups(&app).await;
    let g = gs.as_array().unwrap().iter().find(|g| g["id"] == e[0]).unwrap();
    assert_eq!(g["name"], format!("{DEV_A} \u{b7} user-{}", &uid(3)[..8]));
    // GET /groups lists members
    let g = gs.as_array().unwrap().iter().find(|g| g["id"] == a[0]).unwrap();
    assert_eq!(g["members"].as_array().unwrap().len(), 1);
    assert_eq!(g["members"][0]["device"], DEV_A);
    assert_eq!(g["nx2apple"], false);
}

#[tokio::test]
async fn pairing_with_a_group_consumes_pending_group_at_first_register() {
    let app = App::new();
    let a = app.register("old-console", &[(&uid(1), "Wilson")]).await.remove(0);
    // existing group
    let r = pair_start(&app, json!({"group": a})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    pair_redeem(&app, r.json()["code"].as_str().unwrap(), "new-console").await;
    let l = basic_json(&app, "GET", "/devices", json!(null)).await.json();
    assert_eq!(l["devices"][0]["pending_group"], a);
    let got = app.register("new-console", &[(&uid(5), "Wilson"), (&uid(6), "Kid")]).await;
    assert_eq!(got[0], a, "first user joins the pending group");
    assert_ne!(got[1], a, "the second user gets a group of its own");
    let l = basic_json(&app, "GET", "/devices", json!(null)).await.json();
    assert!(l["devices"][0]["pending_group"].is_null(), "consumed");
    // a later user of that console: own group
    assert_ne!(app.register("new-console", &[(&uid(7), "Third")]).await[0], a);
    // group_name creates a group at redeem
    let r = pair_start(&app, json!({"group_name": "Family"})).await;
    pair_redeem(&app, r.json()["code"].as_str().unwrap(), "third-console").await;
    let g = app.register("third-console", &[(&uid(8), "x")]).await.remove(0);
    let gs = groups(&app).await;
    assert_eq!(gs.as_array().unwrap().iter().find(|x| x["id"] == g).unwrap()["name"], "Family");
    // unknown group -> 404; empty name -> 400; no body still works
    assert_eq!(pair_start(&app, json!({"group":"nope"})).await.status, 404);
    assert_eq!(pair_start(&app, json!({"group_name":"  "})).await.status, 400);
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair/start").header("authorization", basic()), vec![]).await;
    assert_eq!(r.status, 200);
    pair_redeem(&app, r.json()["code"].as_str().unwrap(), "plain").await;
    assert!(app.register("plain", &[(&uid(10), "p")]).await[0].starts_with("g-"));
    // a pending group that was deleted meanwhile falls back to a new group
    let n = basic_json(&app, "POST", "/groups", json!({"name":"Temp"})).await.json()["id"].as_str().unwrap().to_string();
    let r = pair_start(&app, json!({"group": n})).await;
    pair_redeem(&app, r.json()["code"].as_str().unwrap(), "late").await;
    assert_eq!(basic_json(&app, "DELETE", &format!("/groups/{n}"), json!(null)).await.status, 200);
    assert_ne!(app.register("late", &[(&uid(11), "l")]).await[0], n);
}

async fn upload_for(app: &App, g: &str, dev: &str, title: u64, uidn: u8, content: &str) -> Z {
    let z = build_zip(title, uid_bytes(uidn), &[("save.bin", content.as_bytes())]);
    let r = app.upload(g, &title_hex(title), &z, 0, dev).await;
    assert_eq!(r.status, 200, "{}", r.text());
    z
}

#[tokio::test]
async fn move_with_and_without_carry() {
    let app = App::new();
    let a = app.register(DEV_A, &[(&uid(1), "Wilson")]).await.remove(0);
    let b = app.register(DEV_B, &[(&uid(9), "Wilson")]).await.remove(0);
    let (t1, t2, t3) = (0x0100000000001001u64, 0x0100000000001002u64, 0x0100000000001003u64);
    let za1 = upload_for(&app, &a, DEV_A, t1, 1, "a-one").await;
    let za2 = upload_for(&app, &a, DEV_A, t2, 1, "a-two").await;
    let _zb2 = upload_for(&app, &b, DEV_B, t2, 9, "b-two").await;
    let zb3 = upload_for(&app, &b, DEV_B, t3, 9, "b-three").await;
    // move device B's user into group A with carry (default): B's t3 is new to A -> copied, t2 untouched
    let r = app.put_json("/profiles/map", json!({"device":DEV_B,"uid":uid(9),"profile":a})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["profile"], a);
    assert_eq!(r.json()["carried"], 1);
    let ix = app.get(&format!("/saves/{a}/{}", title_hex(t3))).await.json();
    assert_eq!(ix["rev"], 1);
    assert_eq!(ix["history"][0]["device"], DEV_B, "device of the original upload");
    assert_eq!(ix["history"][0]["note"], format!("\u{5e76}\u{5165}\u{81ea} {DEV_B} \u{b7} Wilson"));
    let d = app.get(&format!("/saves/{a}/{}/data", title_hex(t3))).await;
    assert_eq!(d.body.to_vec(), zb3.bytes);
    // t2 existed in A: left alone (still the A zip, one revision); t1 untouched
    let ix = app.get(&format!("/saves/{a}/{}", title_hex(t2))).await.json();
    assert_eq!(ix["history"].as_array().unwrap().len(), 1);
    assert_eq!(app.get(&format!("/saves/{a}/{}/data", title_hex(t2))).await.body.to_vec(), za2.bytes);
    // the old group keeps its saves
    assert_eq!(app.get(&format!("/saves?profile={b}")).await.json().as_array().unwrap().len(), 2);
    // register now answers with the new group
    assert_eq!(app.register(DEV_B, &[(&uid(9), "Wilson")]).await[0], a);

    // without carry: nothing is copied
    let c = app.register("dev-c", &[(&uid(20), "C")]).await.remove(0);
    let zc = upload_for(&app, &c, "dev-c", 0x0100000000001004, 20, "c-four").await;
    let r = app.put_json("/profiles/map", json!({"device":"dev-c","uid":uid(20),"profile":a,"carry":false})).await;
    assert_eq!(r.json()["carried"], 0);
    assert_eq!(app.get(&format!("/saves/{a}/{}", title_hex(0x0100000000001004))).await.status, 404);
    assert_eq!(app.get(&format!("/saves?profile={c}")).await.json().as_array().unwrap().len(), 1);
    let _ = (za1, zc);
    // moving to the same group again carries nothing
    let r = app.put_json("/profiles/map", json!({"device":"dev-c","uid":uid(20),"profile":a})).await;
    assert_eq!(r.json()["carried"], 0);
}

#[tokio::test]
async fn group_api_rules_and_delete() {
    let app = App::new();
    // Basic auth only for the groups API? (the API accepts master token too)
    let r = basic_json(&app, "POST", "/groups", json!({"name":"  Family "})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("g-") && valid(&id));
    assert_eq!(r.json()["name"], "Family");
    assert_eq!(basic_json(&app, "POST", "/groups", json!({"name":" "})).await.status, 400);
    assert_eq!(basic_json(&app, "PUT", &format!("/groups/{id}"), json!({"name":"Fam"})).await.status, 200);
    assert_eq!(basic_json(&app, "PUT", "/groups/nope", json!({"name":"x"})).await.status, 404);
    let gs = groups(&app).await;
    let g = gs.as_array().unwrap().iter().find(|g| g["id"] == id).unwrap();
    assert_eq!((g["name"].as_str(), g["titles"].as_u64(), g["size"].as_u64()), (Some("Fam"), Some(0), Some(0)));
    // members block deletion
    app.put_json("/profiles/map", json!({"device":DEV_A,"uid":uid(1),"profile":id})).await;
    assert_eq!(basic_json(&app, "DELETE", &format!("/groups/{id}"), json!(null)).await.status, 409);
    let other = app.register(DEV_B, &[(&uid(2), "B")]).await.remove(0);
    app.put_json("/profiles/map", json!({"device":DEV_A,"uid":uid(1),"profile":other})).await;
    // no members, no saves -> deletable; saves block it
    let z = upload_for(&app, &id, DEV_A, 0x0100000000001001, 1, "x").await;
    let r = basic_json(&app, "DELETE", &format!("/groups/{id}"), json!(null)).await;
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 1);
    let gs = groups(&app).await;
    let g = gs.as_array().unwrap().iter().find(|g| g["id"] == id).unwrap();
    assert_eq!((g["titles"].as_u64(), g["size"].as_u64()), (Some(1), Some(z.bytes.len() as u64)));
    let empty = basic_json(&app, "POST", "/groups", json!({"name":"Empty"})).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(basic_json(&app, "DELETE", &format!("/groups/{empty}"), json!(null)).await.status, 200);
    assert_eq!(basic_json(&app, "DELETE", &format!("/groups/{empty}"), json!(null)).await.status, 404);
}

#[tokio::test]
async fn nx2apple_group_cannot_be_deleted_and_unknown_keys_survive() {
    let app = App::new();
    let id = basic_json(&app, "POST", "/groups", json!({"name":"Phone"})).await.json()["id"].as_str().unwrap().to_string();
    // a future NX2Apple setting lives in profiles.json next to profiles and map
    let path = app.data().join("profiles.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    v["nx2apple"] = json!({"group": id});
    std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
    let app = app.restart(Opts::default());
    let gs = groups(&app).await;
    assert_eq!(gs.as_array().unwrap().iter().find(|g| g["id"] == id).unwrap()["nx2apple"], true);
    assert_eq!(basic_json(&app, "DELETE", &format!("/groups/{id}"), json!(null)).await.status, 409);
    // writes keep the key
    app.register(DEV_A, &[(&uid(1), "W")]).await;
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(v["nx2apple"]["group"], id);
}

#[tokio::test]
async fn groups_persist_across_restart() {
    let app = App::new();
    let a = app.register(DEV_A, &[(&uid(1), "Wilson")]).await;
    app.put_json("/titles/0100000000001000", json!({"name":"Some Game"})).await;
    let z = save("x");
    assert_eq!(app.upload(&a[0], &t(), &z, 0, DEV_A).await.status, 200);
    let app = app.restart(Opts::default());
    assert_eq!(app.register(DEV_A, &[(&uid(1), "Wilson")]).await[0], a[0]);
    let heads = app.get("/saves").await.json();
    assert_eq!(heads[0]["rev"], 1);
    let r = app.get(&format!("/saves/{}/{}/data", a[0], t())).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body.to_vec(), z.bytes);
    // rename a group via the old endpoint too
    assert_eq!(app.put_json(&format!("/profiles/{}", a[0]), json!({"name":"Wilson W"})).await.status, 200);
    assert_eq!(app.get("/saves").await.json()[0]["profile_name"], "Wilson W");
}

// ---------------------------------------------------------------- upload

#[tokio::test]
async fn upload_dedup_conflict_force_download() {
    let app = App::new();
    let p = setup(&app).await;
    let a = save("AAAA");
    let r = app.upload(&p, &t(), &a, 0, DEV_A).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!((j["rev"].as_u64(), j["unchanged"].as_bool()), (Some(1), Some(false)));
    assert_eq!(j["content"], a.content);

    // same content, different zip bytes (other console: different uid + timestamp in the meta)
    let mut m = default_meta(TITLE, uid_bytes(9));
    m.timestamp += 99;
    let a2 = build_zip_with(Some(&m), &[("save.bin", b"AAAA"), ("sub/m.txt", b"meta")], &[], false);
    assert_eq!(a2.content, a.content);
    assert_ne!(sha_hex(&a2.bytes), sha_hex(&a.bytes));
    let r = app.upload(&p, &t(), &a2, 0, DEV_B).await;
    assert_eq!(r.status, 200);
    assert_eq!((r.json()["unchanged"].as_bool(), r.json()["rev"].as_u64()), (Some(true), Some(1)), "dedup by content hash, whatever the base");
    assert_eq!(app.get(&format!("/saves/{p}/{}", t())).await.json()["history"].as_array().unwrap().len(), 1);

    let b = save("BBBB");
    // stale base -> 409 with the head
    let r = app.upload(&p, &t(), &b, 0, DEV_B).await;
    assert_eq!(r.status, 409);
    let j = r.json();
    assert_eq!((j["rev"].as_u64(), j["device"].as_str()), (Some(1), Some(DEV_A)));
    assert_eq!(j["content"], a.content);
    assert!(j["saved_at"].as_i64().unwrap() > 0);
    // right base
    let r = app.upload(&p, &t(), &b, 1, DEV_A).await;
    assert_eq!((r.status.as_u16(), r.json()["rev"].as_u64()), (200, Some(2)));
    // force with a wrong base
    let c = save("CCCC");
    assert_eq!(app.upload(&p, &t(), &c, 1, DEV_B).await.status, 409);
    let r = app.upload_raw(&p, &t(), &c.bytes, &sha_hex(&c.bytes), &c.content, 1, DEV_B, &[("x-save-force", "1")]).await;
    assert_eq!((r.status.as_u16(), r.json()["rev"].as_u64()), (200, Some(3)));

    // download head: exact bytes + headers
    let d = app.api("GET", &format!("/saves/{p}/{}/data", t()), DEV_B, vec![]).await;
    assert_eq!(d.status, 200);
    assert_eq!(d.body.to_vec(), c.bytes);
    assert_eq!(d.hdr("x-save-rev"), "3");
    assert_eq!(d.hdr("x-save-sha256"), sha_hex(&c.bytes));
    assert_eq!(d.hdr("x-save-content"), c.content);
    assert_eq!(d.hdr("content-type"), "application/zip");
    // old revision
    let d = app.get(&format!("/saves/{p}/{}/data?rev=2", t())).await;
    assert_eq!(d.body.to_vec(), b.bytes);
    assert_eq!(d.hdr("x-save-rev"), "2");
    assert_eq!(app.get(&format!("/saves/{p}/{}/data?rev=99", t())).await.status, 404);

    // meta + history
    let m = app.get(&format!("/saves/{p}/{}", t())).await.json();
    assert_eq!(m["rev"], 3);
    assert_eq!(m["next_rev"], 4);
    let h = m["history"].as_array().unwrap();
    assert_eq!(h.len(), 3);
    assert_eq!(h[0]["device"], DEV_A);
    assert_eq!(h[2]["device"], DEV_B);
    assert_eq!(h[0]["uid"], uid(1));
    assert_eq!(h[0]["zip_sha"], sha_hex(&a.bytes));
    assert_eq!(m["meta"]["rev"], 3);

    // list + filter
    let l = app.get("/saves").await.json();
    assert_eq!(l.as_array().unwrap().len(), 1);
    assert_eq!(l[0]["revisions"], 3);
    assert_eq!(l[0]["title"], t());
    assert_eq!(l[0]["rev"], 3);
    assert_eq!(l[0]["size"].as_u64().unwrap(), c.bytes.len() as u64);
    assert_eq!(app.get(&format!("/saves?profile={p}")).await.json().as_array().unwrap().len(), 1);
    assert_eq!(app.get("/saves?profile=nobody").await.json().as_array().unwrap().len(), 0);
    assert_eq!(app.get("/saves?profile=BAD").await.status, 400);
}

#[tokio::test]
async fn put_check_order_and_rejections() {
    let app = App::with(Opts { max_bytes: 4096, ..Opts::default() });
    let p = setup(&app).await;
    let ok = save("ok");
    let good_sha = sha_hex(&ok.bytes);

    // unknown profile
    assert_eq!(app.upload("nobody", &t(), &ok, 0, DEV_A).await.status, 404);
    // missing / malformed headers -> 400
    let r = app.upload(&p, &t(), &ok, 0, "").await;
    assert_eq!(r.status, 400, "missing X-Device");
    let r = app.send(Request::builder().method("PUT").uri(format!("/api/v2/saves/{p}/{}/data", t())).header("authorization", format!("Bearer {TOKEN}")).header("x-device", DEV_A), ok.bytes.clone()).await;
    assert_eq!(r.status, 400);
    let r = app.upload_raw(&p, &t(), &ok.bytes, "xyz", &ok.content, 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    let r = app.upload_raw(&p, &t(), &ok.bytes, &good_sha, "xyz", 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    let r = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v2/saves/{p}/{}/data", t()))
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("x-device", DEV_A)
                .header("x-save-sha256", &good_sha)
                .header("x-save-content", &ok.content)
                .header("x-save-base-rev", "abc"),
            ok.bytes.clone(),
        )
        .await;
    assert_eq!(r.status, 400);

    // zip sha mismatch
    let r = app.upload_raw(&p, &t(), &ok.bytes, &sha_hex(b"other"), &ok.content, 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    assert!(r.json()["error"].as_str().unwrap().contains("sha256"));
    // not a zip (sha matches)
    let junk = b"this is not a zip".to_vec();
    let r = app.upload_raw(&p, &t(), &junk, &sha_hex(&junk), &ok.content, 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    // zip without meta
    let nometa = build_zip_with(None, &[("a", b"1")], &[], true);
    assert_eq!(app.upload(&p, &t(), &nometa, 0, DEV_A).await.status, 400);
    // meta with a bad magic
    let mut bad = default_meta(TITLE, uid_bytes(1)).encode();
    bad[0] ^= 0xff;
    let z = {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("a", o).unwrap();
        w.write_all(b"1").unwrap();
        w.start_file(".nx_save_meta.bin", o).unwrap();
        w.write_all(&bad).unwrap();
        w.finish().unwrap().into_inner()
    };
    let r = app.upload_raw(&p, &t(), &z, &sha_hex(&z), &spec_content_hash(&[("a", b"1")], &[]), 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    // short meta
    let z = {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let o = zip::write::SimpleFileOptions::default();
        w.start_file(".nx_save_meta.bin", o).unwrap();
        w.write_all(&default_meta(TITLE, uid_bytes(1)).encode()[..40]).unwrap();
        w.finish().unwrap().into_inner()
    };
    assert_eq!(app.upload_raw(&p, &t(), &z, &sha_hex(&z), &spec_content_hash(&[], &[]), 0, DEV_A, &[]).await.status, 400);
    // applicationID != URL title
    let other = build_zip(0x0100000000001000, uid_bytes(1), &[("a", b"1")]);
    let r = app.upload(&p, &t(), &other, 0, DEV_A).await;
    assert_eq!(r.status, 400);
    assert!(r.json()["error"].as_str().unwrap().contains("applicationID"));
    // content hash header mismatch
    let r = app.upload_raw(&p, &t(), &ok.bytes, &good_sha, &sha_hex(b"nope"), 0, DEV_A, &[]).await;
    assert_eq!(r.status, 400);
    assert!(r.json()["error"].as_str().unwrap().contains("content"));
    // unsafe entry names
    for name in ["../evil", "/abs", "a/../b", "a\\b", "c:x", "a//b"] {
        let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[(name, b"x")], &[], true);
        let r = app.upload_raw(&p, &t(), &z.bytes, &sha_hex(&z.bytes), &z.content, 0, DEV_A, &[]).await;
        assert_eq!(r.status, 400, "{name}");
    }
    // oversize: streamed cap and Content-Length precheck
    let big = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("big", &vec![0x5a; 6000])], &[], false);
    assert!(big.bytes.len() > 4096);
    let r = app.upload(&p, &t(), &big, 0, DEV_A).await;
    assert_eq!(r.status, 413);
    let r = app.upload_raw(&p, &t(), &big.bytes, &sha_hex(&big.bytes), &big.content, 0, DEV_A, &[("content-length", "999999")]).await;
    assert_eq!(r.status, 413);
    // nothing was stored and no temp files are left behind
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 0);
    assert_eq!(std::fs::read_dir(app.data().join("tmp")).unwrap().count(), 0);
    // and a good one still goes through
    assert_eq!(app.upload(&p, &t(), &ok, 0, DEV_A).await.status, 200);
}

#[tokio::test]
async fn zip_with_explicit_dirs_stored_and_implied_dirs() {
    let app = App::new();
    let p = setup(&app).await;
    // explicit dir entries incl. an empty dir, stored (no compression)
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("a/b/c.txt", b"deep"), ("top.bin", b"t")], &["a/", "a/b/", "empty/"], false);
    let r = app.upload(&p, &t(), &z, 0, DEV_A).await;
    assert_eq!(r.status, 200, "{}", r.text());
    // implied dirs (no explicit entries) of the same tree differ only by the empty dir
    let z2 = build_zip_with(Some(&default_meta(TITLE, uid_bytes(1))), &[("a/b/c.txt", b"deep"), ("top.bin", b"t")], &[], true);
    assert_ne!(z.content, z2.content);
    let r = app.upload(&p, &t(), &z2, 1, DEV_A).await;
    assert_eq!((r.status.as_u16(), r.json()["rev"].as_u64()), (200, Some(2)));
    // explicit a/ + a/b/ entries equal implied ones
    let z3 = build_zip_with(Some(&default_meta(TITLE, uid_bytes(2))), &[("a/b/c.txt", b"deep"), ("top.bin", b"t")], &["a/", "a/b/"], true);
    assert_eq!(z3.content, z2.content);
    let r = app.upload(&p, &t(), &z3, 2, DEV_B).await;
    assert_eq!(r.json()["unchanged"], true);
}

// ---------------------------------------------------------------- leases

#[tokio::test]
async fn leases() {
    let app = App::new();
    let p = setup(&app).await;
    let z = save("one");
    assert_eq!(app.upload(&p, &t(), &z, 0, DEV_A).await.status, 200);
    let lp = format!("/saves/{p}/{}/lease", t());
    assert_eq!(app.api("POST", &lp, "", vec![]).await.status, 400, "device required");
    let r = app.api("POST", &lp, DEV_B, vec![]).await;
    assert_eq!(r.status, 200);
    assert!(r.json()["expires"].as_i64().unwrap() > app.st.admin().store.now() + 590);
    // shown in the listing and the detail
    assert_eq!(app.get("/saves").await.json()[0]["lease"]["device"], DEV_B);
    assert_eq!(app.get(&format!("/saves/{p}/{}", t())).await.json()["lease"]["device"], DEV_B);
    // the other device is locked out
    assert_eq!(app.api("POST", &lp, DEV_A, vec![]).await.status, 423);
    let r = app.api("GET", &format!("/saves/{p}/{}/data", t()), DEV_A, vec![]).await;
    assert_eq!(r.status, 423);
    assert_eq!(r.json()["device"], DEV_B);
    let z2 = save("two");
    assert_eq!(app.upload(&p, &t(), &z2, 1, DEV_A).await.status, 423);
    // force bypasses (upload and download), history download is never leased
    let r = app.upload_raw(&p, &t(), &z2.bytes, &sha_hex(&z2.bytes), &z2.content, 1, DEV_A, &[("x-save-force", "1")]).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.api("GET", &format!("/saves/{p}/{}/data?force=1", t()), DEV_A, vec![]).await.status, 200);
    assert_eq!(app.api("GET", &format!("/saves/{p}/{}/data?rev=1", t()), DEV_A, vec![]).await.status, 200);
    // the holder can do everything, renew, and DELETE by another device is a no-op
    assert_eq!(app.api("GET", &format!("/saves/{p}/{}/data", t()), DEV_B, vec![]).await.status, 200);
    assert_eq!(app.api("POST", &lp, DEV_B, vec![]).await.status, 200);
    assert_eq!(app.api("DELETE", &lp, DEV_A, vec![]).await.status, 200);
    assert_eq!(app.api("GET", &format!("/saves/{p}/{}/data", t()), DEV_A, vec![]).await.status, 423);
    assert_eq!(app.api("DELETE", &lp, DEV_B, vec![]).await.status, 200);
    assert_eq!(app.api("GET", &format!("/saves/{p}/{}/data", t()), DEV_A, vec![]).await.status, 200);
    // expiry after 10 minutes
    assert_eq!(app.api("POST", &lp, DEV_B, vec![]).await.status, 200);
    app.st.admin().store.advance_clock(599);
    assert_eq!(app.api("POST", &lp, DEV_A, vec![]).await.status, 423);
    app.st.admin().store.advance_clock(2);
    assert_eq!(app.api("POST", &lp, DEV_A, vec![]).await.status, 200);
}

// ---------------------------------------------------------------- history

#[tokio::test]
async fn rollback_delete_and_retention() {
    let app = App::with(Opts { keep: 3, ..Opts::default() });
    let p = setup(&app).await;
    let zs: Vec<Z> = (1..=5).map(|i| save(&format!("v{i}"))).collect();
    for (i, z) in zs.iter().enumerate() {
        let r = app.upload(&p, &t(), z, i as u64, DEV_A).await;
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["rev"], (i + 1) as u64);
    }
    let m = app.get(&format!("/saves/{p}/{}", t())).await.json();
    let revs: Vec<u64> = m["history"].as_array().unwrap().iter().map(|h| h["rev"].as_u64().unwrap()).collect();
    assert_eq!(revs, vec![3, 4, 5], "newest KEEP revisions");
    let dir = app.data().join("saves").join(&p).join(t());
    let mut files: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    files.sort();
    assert_eq!(files, vec!["meta.json", "r3.zip", "r4.zip", "r5.zip"], "pruned blobs removed, no tmp files");

    // delete the head: refused; delete a middle one; unknown
    let rp = |n: u64| format!("/saves/{p}/{}/revs/{n}", t());
    assert_eq!(app.api("DELETE", &rp(5), DEV_A, vec![]).await.status, 400);
    assert_eq!(app.api("DELETE", &rp(4), DEV_A, vec![]).await.status, 200);
    assert_eq!(app.api("DELETE", &rp(4), DEV_A, vec![]).await.status, 404);
    assert!(!dir.join("r4.zip").exists());

    // rollback r3 -> becomes the new head as r6, revision numbers never reused
    let rb = |n: u64| format!("/saves/{p}/{}/rollback?rev={n}", t());
    assert_eq!(app.api("POST", &format!("/saves/{p}/{}/rollback", t()), DEV_A, vec![]).await.status, 400);
    assert_eq!(app.api("POST", &rb(42), DEV_A, vec![]).await.status, 404);
    let r = app.api("POST", &rb(3), "web", vec![]).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["rev"], 6);
    assert_eq!(r.json()["unchanged"], false);
    let d = app.get(&format!("/saves/{p}/{}/data", t())).await;
    assert_eq!(d.hdr("x-save-rev"), "6");
    assert_eq!(d.body.to_vec(), zs[2].bytes, "rollback copy is byte-identical");
    assert_eq!(d.hdr("x-save-content"), zs[2].content);
    let m = app.get(&format!("/saves/{p}/{}", t())).await.json();
    let last = m["history"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["device"].as_str(), last["note"].as_str()), (Some("web"), Some("rollback to r3")));
    // retention applied again (keep 3): r3, r5, r6 -> r5, r6 + ... newest three
    assert_eq!(m["history"].as_array().unwrap().len(), 3);
    // rolling back to the content that is already head is a no-op
    let r = app.api("POST", &rb(6), DEV_A, vec![]).await;
    assert_eq!(r.json()["unchanged"], true);
    let r = app.api("POST", &rb(3), DEV_A, vec![]).await;
    assert_eq!((r.json()["unchanged"].as_bool(), r.json()["rev"].as_u64()), (Some(true), Some(6)));
}

#[tokio::test]
async fn titles_and_names() {
    let app = App::new();
    let p = setup(&app).await;
    let z = save("x");
    let r = app.upload_raw(&p, &t(), &z.bytes, &sha_hex(&z.bytes), &z.content, 0, DEV_A, &[("x-title-name", "Super%20Smash%20Bros.%20%E7%81%AF")]).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.get("/saves").await.json()[0]["title_name"], "Super Smash Bros. 灯");
    let r = app.put_json(&format!("/titles/{}", t()), json!({"name":"Smash"})).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.get(&format!("/saves/{p}/{}", t())).await.json()["title_name"], "Smash");
    assert_eq!(app.put_json(&format!("/titles/{}", t()), json!({})).await.status, 400);
    assert_eq!(app.put_json(&format!("/titles/{}", t()), json!({"aliases":["Smash Folder"]})).await.status, 200);
    // the alias shows up as a JKSV folder
    let r = app.dav("PROPFIND", "/", vec![]).await;
    let names: Vec<String> = jksv_parse(&r.text()).iter().map(|e| href_name(&e.0)).collect();
    assert!(names.contains(&"Smash Folder".to_string()), "{names:?}");
}

// ---------------------------------------------------------------- concurrency / robustness

#[tokio::test]
async fn concurrent_uploads_serialise_per_save() {
    let app = std::sync::Arc::new(App::new());
    let p = setup(&app).await;
    let first = save("base");
    assert_eq!(app.upload(&p, &t(), &first, 0, DEV_A).await.status, 200);
    let mut tasks = vec![];
    for i in 0..8 {
        let app = app.clone();
        let p = p.clone();
        tasks.push(tokio::spawn(async move {
            let z = save(&format!("racer-{i}"));
            app.upload(&p, &t(), &z, 1, &format!("dev{i}")).await.status.as_u16()
        }));
    }
    let mut codes = vec![];
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    assert_eq!(codes.iter().filter(|c| **c == 200).count(), 1, "exactly one racer wins: {codes:?}");
    assert_eq!(codes.iter().filter(|c| **c == 409).count(), 7, "{codes:?}");
    let m = app.get(&format!("/saves/{p}/{}", t())).await.json();
    assert_eq!(m["rev"], 2);
    assert_eq!(m["history"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn different_saves_are_independent_and_stray_tmp_is_cleaned() {
    let app = App::new();
    let p = setup(&app).await;
    let t2 = title_hex(0x0100000000001000);
    assert_eq!(app.upload(&p, &t(), &save("a"), 0, DEV_A).await.status, 200);
    let z = build_zip(0x0100000000001000, uid_bytes(1), &[("x", b"y")]);
    assert_eq!(app.upload(&p, &t2, &z, 0, DEV_A).await.status, 200);
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 2);
    // leftovers of an interrupted upload are removed on start
    std::fs::write(app.data().join("tmp").join("up-stale"), b"junk").unwrap();
    let app = app.restart(Opts::default());
    assert_eq!(std::fs::read_dir(app.data().join("tmp")).unwrap().count(), 0);
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn utf8_device_name_header_is_accepted() {
    // Consoles send the device name as raw UTF-8 bytes (e.g. a CJK console nickname).
    let app = App::with(Opts::default());
    let p = setup(&app).await;
    let s = save("cjk");
    let dev = axum::http::HeaderValue::from_bytes("w的Switch".as_bytes()).unwrap();
    let r = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v2/saves/{p}/{}/data", t()))
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("x-device", dev)
                .header("x-save-sha256", sha_hex(&s.bytes))
                .header("x-save-content", &s.content)
                .header("x-save-base-rev", "0"),
            s.bytes.clone(),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.json());
    assert_eq!(r.json()["device"].as_str().unwrap_or("w的Switch"), "w的Switch");
}
