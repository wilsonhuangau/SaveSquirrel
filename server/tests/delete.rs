//! DESIGN 8.7: deleting members, devices and groups.
mod common;
use axum::http::Request;
use common::*;
use serde_json::{Value, json};

fn t() -> String {
    title_hex(TITLE)
}
fn save(c: &str) -> Z {
    build_zip(TITLE, uid_bytes(1), &[("save.bin", c.as_bytes()), ("sub/m.txt", b"meta")])
}

async fn groups(app: &App) -> Vec<Value> {
    app.admin("GET", "/groups", None).await.json().as_array().unwrap().clone()
}
fn gids(gs: &[Value]) -> Vec<String> {
    gs.iter().map(|g| g["id"].as_str().unwrap().to_string()).collect()
}
async fn pair(app: &App, device: &str) -> String {
    let code = app.admin("POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":device})).unwrap()).await;
    assert_eq!(r.status, 200);
    r.json()["token"].as_str().unwrap().to_string()
}
async fn devices(app: &App) -> Vec<String> {
    app.admin("GET", "/devices", None).await.json()["devices"].as_array().unwrap().iter().map(|d| d["device"].as_str().unwrap().to_string()).collect()
}
async fn members(app: &App) -> Vec<(String, String)> {
    let v = app.get("/profiles").await.json();
    v["map"].as_array().unwrap().iter().map(|m| (m["device"].as_str().unwrap().into(), m["uid"].as_str().unwrap().into())).collect()
}
async fn kinds(app: &App) -> Vec<String> {
    app.get("/activity?limit=500").await.json().as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn member_delete_keeps_saves_and_reregister_gets_a_new_group() {
    let app = App::new();
    let g = app.group_of("sw-a", 1, "Wilson").await;
    assert_eq!(app.put_save(&g, &save("v1"), "sw-a").await.status, 200);
    let body = json!({"device":"sw-a","uid":uid(1)});
    // needs the web login, a valid uid, an existing member
    assert_eq!(app.api("DELETE", "/members", "", serde_json::to_vec(&body).unwrap()).await.status, 403);
    assert_eq!(app.admin("DELETE", "/members", Some(json!({"device":"sw-a","uid":"zz"}))).await.status, 400);
    assert_eq!(app.admin("DELETE", "/members", Some(json!({"device":"nope","uid":uid(1)}))).await.status, 404);
    assert_eq!(app.admin("DELETE", "/members", Some(json!({"device":"sw-a"}))).await.status, 400);
    assert_eq!(members(&app).await.len(), 1);

    let r = app.admin("DELETE", "/members", Some(body.clone())).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["ok"], true);
    assert_eq!(j["members"], json!([{"device":"sw-a","uid":uid(1),"nickname":"Wilson","group":g}]));
    assert_eq!(j["groups"], json!([]));
    assert!(members(&app).await.is_empty());
    // group and saves stay
    assert!(gids(&groups(&app).await).contains(&g));
    assert_eq!(app.heads(&g).await.len(), 1);
    assert_eq!(app.admin("DELETE", "/members", Some(body)).await.status, 404, "already gone");
    // the console registers again: a new own group, the old one is untouched
    let g2 = app.group_of("sw-a", 1, "Wilson").await;
    assert_ne!(g, g2);
    assert!(app.heads(&g2).await.is_empty());
    assert_eq!(app.heads(&g).await.len(), 1);
    let k = kinds(&app).await;
    assert_eq!(k.iter().filter(|k| *k == "member_delete").count(), 1);
    let ev = app.get("/activity?limit=500").await.json();
    let e = ev.as_array().unwrap().iter().find(|e| e["kind"] == "member_delete").unwrap();
    assert_eq!((e["device"].as_str(), e["group"].as_str()), (Some("sw-a"), Some(g.as_str())));
}

#[tokio::test]
async fn member_delete_with_drop_empty_groups_trashes_saves_but_keeps_shared_groups() {
    let app = App::new();
    let g = app.group_of("sw-a", 1, "Wilson").await;
    assert_eq!(app.put_save(&g, &save("v1"), "sw-a").await.status, 200);
    // second member of the same group: the group survives when only one leaves
    let r = app.admin("PUT", "/profiles/map", Some(json!({"device":"sw-a","uid":uid(2),"profile":g,"carry":false}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let r = app.admin("DELETE", "/members", Some(json!({"device":"sw-a","uid":uid(2),"drop_empty_groups":true}))).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["groups"], json!([]));
    assert!(gids(&groups(&app).await).contains(&g));
    // last member leaves: the group goes, saves to the trash
    let r = app.admin("DELETE", "/members", Some(json!({"device":"sw-a","uid":uid(1),"drop_empty_groups":true}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["groups"].as_array().unwrap().len(), 1);
    assert_eq!(j["groups"][0]["id"], g.as_str());
    assert_eq!(j["groups"][0]["saves"], 1);
    let trash = j["groups"][0]["trash"][0].as_str().unwrap();
    assert!(app.data().join(trash).join("meta.json").exists(), "{trash}");
    assert!(!gids(&groups(&app).await).contains(&g));
    assert!(!app.data().join("saves").join(&g).exists());
    assert_eq!(app.get(&format!("/saves/{g}/{}", t())).await.status, 404);
    assert!(kinds(&app).await.iter().any(|k| k == "group_delete"));
}

#[tokio::test]
async fn device_delete_purge_vs_revoke_only() {
    let app = App::new();
    let tok = pair(&app, "sw-p").await;
    let g = app.group_of("sw-p", 1, "A").await;
    let _ = app.group_of("sw-p", 2, "B").await;
    let _ = app.group_of("sw-q", 1, "C").await;
    assert_eq!(devices(&app).await, vec!["sw-p"]);
    // without purge: revoke only, members stay (old behaviour)
    let r = app.admin("DELETE", "/devices/sw-p", None).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(devices(&app).await.is_empty());
    assert_eq!(members(&app).await.len(), 3);
    assert_eq!(app.admin("DELETE", "/devices/sw-p", None).await.status, 404);
    // revoked token is refused
    let b = Request::builder().method("GET").uri("/api/v2/ping").header("authorization", format!("Bearer {tok}"));
    assert_ne!(app.send(b, vec![]).await.status, 200);
    // purge on a console that was never paired (members only) works; groups stay without drop
    let r = app.admin("DELETE", "/devices/sw-q?purge=1", None).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["devices"], json!([{"device":"sw-q","revoked":false,"members":1}]));
    assert_eq!(j["members"].as_array().unwrap().len(), 1);
    assert_eq!(j["groups"], json!([]));
    assert_eq!(members(&app).await.len(), 2);
    assert_eq!(app.admin("DELETE", "/devices/sw-q?purge=1", None).await.status, 404);
    // purge of a paired device with members: token revoked and members gone, groups stay
    let tok2 = pair(&app, "sw-r").await;
    let _ = app.group_of("sw-r", 1, "D").await;
    let r = app.admin("DELETE", "/devices/sw-r?purge=1", None).await;
    assert_eq!(r.json()["devices"], json!([{"device":"sw-r","revoked":true,"members":1}]));
    assert!(devices(&app).await.is_empty());
    let b = Request::builder().method("GET").uri("/api/v2/ping").header("authorization", format!("Bearer {tok2}"));
    assert_ne!(app.send(b, vec![]).await.status, 200);
    assert!(gids(&groups(&app).await).contains(&g), "groups are kept without drop_empty_groups");
    // device tokens cannot do it
    assert_eq!(app.api("DELETE", "/devices/sw-p?purge=1", "", vec![]).await.status, 401);
    let k = kinds(&app).await;
    assert_eq!(k.iter().filter(|k| *k == "device_delete").count(), 2);
    assert_eq!(k.iter().filter(|k| *k == "device_revoke").count(), 1);
    assert_eq!(k.iter().filter(|k| *k == "member_delete").count(), 2);
}

#[tokio::test]
async fn pending_group_goes_with_the_device() {
    let app = App::new();
    let g = app.admin("POST", "/groups", Some(json!({"name":"Family"}))).await.json()["id"].as_str().unwrap().to_string();
    let code = app.admin("POST", "/pair/start", Some(json!({"group":g}))).await.json()["code"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":"sw-x"})).unwrap()).await;
    assert_eq!(r.status, 200);
    assert_eq!(app.admin("GET", "/devices", None).await.json()["devices"][0]["pending_group"], g.as_str());
    assert_eq!(app.admin("DELETE", "/devices/sw-x?purge=1", None).await.status, 200);
    assert!(devices(&app).await.is_empty(), "pairing record (with its pending_group) is gone");
    // the group itself is not touched
    assert!(gids(&groups(&app).await).contains(&g));
    // re-pairing the same name starts clean
    let _ = pair(&app, "sw-x").await;
    assert_eq!(app.admin("GET", "/devices", None).await.json()["devices"][0]["pending_group"], Value::Null);
}

#[tokio::test]
async fn bulk_delete_with_drop_empty_groups_skips_nx2apple_and_jksv() {
    let app = App::new();
    pair(&app, "sw-1").await;
    pair(&app, "sw-2").await;
    let g1 = app.group_of("sw-1", 1, "A").await;
    let g2 = app.group_of("sw-2", 1, "B").await;
    let g3 = app.group_of("sw-3", 1, "C").await; // stays
    let gnx = app.group_of("sw-1", 2, "N").await; // NX2Apple group
    // shared group: sw-1 u3 and sw-3 u2 are both in "shared"
    let shared = app.admin("POST", "/groups", Some(json!({"name":"Shared"}))).await.json()["id"].as_str().unwrap().to_string();
    for (d, u) in [("sw-1", 3), ("sw-3", 2)] {
        assert_eq!(app.admin("PUT", "/profiles/map", Some(json!({"device":d,"uid":uid(u),"profile":shared,"carry":false}))).await.status, 200);
    }
    // saves in g1, g2, gnx, shared; a jksv group with a save
    for gg in [&g1, &g2, &gnx, &shared] {
        assert_eq!(app.put_save(gg, &save("x"), "sw-1").await.status, 200);
    }
    assert_eq!(app.set_nx2apple(Some(&gnx)).await.status, 200);
    let z = build_zip(TITLE, uid_bytes(9), &[("save.bin", b"j")]);
    assert_eq!(app.dav("PUT", &format!("/{}/Nobody%20-%202025.zip", t().to_uppercase()), z.bytes).await.status, 201);
    assert!(gids(&groups(&app).await).contains(&"jksv".to_string()));
    // map a member into jksv so it can become "empty" by deletion too
    assert_eq!(app.admin("PUT", "/profiles/map", Some(json!({"device":"sw-2","uid":uid(5),"profile":"jksv","carry":false}))).await.status, 200);

    // input validation
    assert_eq!(app.admin("POST", "/devices/delete", Some(json!({"devices":[]}))).await.status, 400);
    assert_eq!(app.api("POST", "/devices/delete", "", serde_json::to_vec(&json!({"devices":["sw-1"]})).unwrap()).await.status, 401);

    let r = app.admin("POST", "/devices/delete", Some(json!({"devices":["sw-1","sw-2","ghost"],"purge":true,"drop_empty_groups":true}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["not_found"], json!(["ghost"]));
    assert_eq!(j["devices"].as_array().unwrap().len(), 2);
    assert_eq!(j["members"].as_array().unwrap().len(), 5); // sw-1: u1 u2 u3, sw-2: u1 u5
    let dropped: Vec<String> = j["groups"].as_array().unwrap().iter().map(|g| g["id"].as_str().unwrap().to_string()).collect();
    let mut want = vec![g1.clone(), g2.clone()];
    want.sort();
    let mut got = dropped.clone();
    got.sort();
    assert_eq!(got, want, "only g1 and g2 became empty and are deletable (shared still has sw-3, gnx is NX2Apple, jksv is exempt)");
    let left = gids(&groups(&app).await);
    for keep in [&g3, &gnx, &shared] {
        assert!(left.contains(keep), "{keep} must stay: {left:?}");
    }
    assert!(left.contains(&"jksv".to_string()));
    assert!(!left.contains(&g1) && !left.contains(&g2));
    // saves of dropped groups are in the trash, the others still there
    for g in [&g1, &g2] {
        assert!(!app.data().join("saves").join(g).exists());
    }
    for g in [&gnx, &shared, &"jksv".to_string()] {
        assert_eq!(app.heads(g).await.len(), 1, "{g}");
    }
    let trash = j["groups"][0]["trash"][0].as_str().unwrap();
    assert!(app.data().join(trash).join("meta.json").exists());
    assert!(devices(&app).await.is_empty());
    let k = kinds(&app).await;
    assert_eq!(k.iter().filter(|k| *k == "device_delete").count(), 2);
    assert_eq!(k.iter().filter(|k| *k == "member_delete").count(), 5);
    assert!(k.iter().filter(|k| *k == "group_delete").count() >= 2);
    // and the empty jksv group, once it has no saves and no members, is still not auto-dropped
    assert!(gids(&groups(&app).await).contains(&"jksv".to_string()));
}

#[tokio::test]
async fn group_delete_with_saves_needs_exact_confirm_and_no_members() {
    let app = App::new();
    let g = app.admin("POST", "/groups", Some(json!({"name":"Old Games"}))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.put_save(&g, &save("v1"), "sw-a").await.status, 200);
    let path = format!("/groups/{g}");
    // plain delete still refuses a group with saves
    assert_eq!(app.admin("DELETE", &path, None).await.status, 409);
    // with_saves: confirm must match exactly
    for body in [json!({"with_saves":true}), json!({"with_saves":true,"confirm":""}), json!({"with_saves":true,"confirm":"old games"}), json!({"with_saves":true,"confirm":g})] {
        let r = app.admin("DELETE", &path, Some(body)).await;
        assert_eq!(r.status, 400, "{}", r.text());
    }
    // device token cannot
    let b = Request::builder().method("DELETE").uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {TOKEN}"));
    assert_eq!(app.send(b, serde_json::to_vec(&json!({"with_saves":true,"confirm":"Old Games"})).unwrap()).await.status, 403);
    assert_eq!(app.heads(&g).await.len(), 1);
    // members block it
    assert_eq!(app.admin("PUT", "/profiles/map", Some(json!({"device":"sw-a","uid":uid(1),"profile":g,"carry":false}))).await.status, 200);
    assert_eq!(app.admin("DELETE", &path, Some(json!({"with_saves":true,"confirm":"Old Games"}))).await.status, 409);
    assert_eq!(app.heads(&g).await.len(), 1);
    assert_eq!(app.admin("DELETE", "/members", Some(json!({"device":"sw-a","uid":uid(1)}))).await.status, 200);
    // NX2Apple group blocks it
    assert_eq!(app.set_nx2apple(Some(&g)).await.status, 200);
    assert_eq!(app.admin("DELETE", &path, Some(json!({"with_saves":true,"confirm":"Old Games"}))).await.status, 409);
    assert_eq!(app.set_nx2apple(None).await.status, 200);
    // for real
    let r = app.admin("DELETE", &path, Some(json!({"with_saves":true,"confirm":"Old Games"}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    assert_eq!(j["group"]["saves"], 1);
    let trash = j["group"]["trash"][0].as_str().unwrap();
    assert!(app.data().join(trash).join("r1.zip").exists());
    assert!(!gids(&groups(&app).await).contains(&g));
    assert!(kinds(&app).await.iter().any(|k| k == "group_delete"));
    // empty group without a body still works as before
    let e = app.admin("POST", "/groups", Some(json!({"name":"Empty"}))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.admin("DELETE", &format!("/groups/{e}"), None).await.status, 200);
}

#[tokio::test]
async fn delete_state_survives_a_restart() {
    let app = App::new();
    pair(&app, "sw-a").await;
    let g = app.group_of("sw-a", 1, "A").await;
    assert_eq!(app.put_save(&g, &save("v"), "sw-a").await.status, 200);
    let r = app.admin("POST", "/devices/delete", Some(json!({"devices":["sw-a"],"purge":true,"drop_empty_groups":true}))).await;
    assert_eq!(r.status, 200);
    let app = app.restart(Opts::default());
    assert!(members(&app).await.is_empty());
    assert!(devices(&app).await.is_empty());
    assert!(!gids(&groups(&app).await).contains(&g));
}
