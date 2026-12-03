mod common;
use axum::http::Request;
use common::*;
use serde_json::json;

async fn start(app: &App) -> String {
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair/start").header("authorization", basic()), vec![]).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let j = r.json();
    let c = j["code"].as_str().unwrap().to_string();
    assert_eq!(c.len(), 6);
    assert!(c.chars().all(|x| x.is_ascii_digit()));
    assert!(j["expires"].as_i64().unwrap() > app.st.admin().store.now() + 590);
    c
}
async fn pair(app: &App, code: &str, device: &str) -> Resp {
    app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":device})).unwrap()).await
}
async fn with(app: &App, tok: &str, path: &str) -> Resp {
    app.send(Request::builder().uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {tok}")), vec![]).await
}
async fn basic_req(app: &App, m: &str, path: &str) -> Resp {
    app.send(Request::builder().method(m).uri(format!("/api/v2{path}")).header("authorization", basic()), vec![]).await
}

#[tokio::test]
async fn pair_flow_token_use_revoke() {
    let app = App::new();
    // start needs Basic (not the master token, not nothing)
    assert_eq!(app.send(Request::builder().method("POST").uri("/api/v2/pair/start"), vec![]).await.status, 401);
    assert_eq!(app.api("POST", "/pair/start", "", vec![]).await.status, 401);
    let code = start(&app).await;
    let r = pair(&app, &code, "  Switch OLED ").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let tok = r.json()["token"].as_str().unwrap().to_string();
    let (owner, hexpart) = tok.split_once('.').expect("<account id>.<hex>");
    assert_eq!(owner, app.st.admin().id);
    assert_eq!(hexpart.len(), 64);
    assert_eq!(r.json()["device"], "Switch OLED");
    // token works for the API (not for the UI/DAV or device admin)
    assert_eq!(with(&app, &tok, "/ping").await.status, 200);
    assert_eq!(with(&app, &tok, "/devices").await.status, 401);
    assert_eq!(app.send(Request::builder().method("PROPFIND").uri("/dav/").header("authorization", format!("Bearer {tok}")), vec![]).await.status, 401);
    // stored hashed
    let file = std::fs::read_to_string(app.data().join("devices.json")).unwrap();
    assert!(!file.contains(&tok) && file.contains(&sha_hex(tok.as_bytes())));
    // code is single use
    assert_eq!(pair(&app, &code, "other").await.status, 403);
    // list
    let l = basic_req(&app, "GET", "/devices").await;
    assert_eq!(l.status, 200);
    let d = &l.json()["devices"][0];
    assert_eq!(d["device"], "Switch OLED");
    assert!(d.get("token_sha256").is_none() && d.get("token").is_none());
    assert!(d["last_seen"].as_i64().unwrap() > 0, "last_seen updated on use");
    assert_eq!(app.get("/devices").await.status, 401, "master token cannot list");
    // revoke
    assert_eq!(basic_req(&app, "DELETE", "/devices/nope").await.status, 404);
    assert_eq!(basic_req(&app, "DELETE", "/devices/Switch%20OLED").await.status, 200);
    let r = with(&app, &tok, "/ping").await;
    assert_eq!(r.status, 401);
    assert_eq!(r.json()["error"], "device revoked");
    assert_eq!(with(&app, "garbage", "/ping").await.json()["error"], "unauthorized");
    assert_eq!(basic_req(&app, "GET", "/devices").await.json()["devices"].as_array().unwrap().len(), 0);
    // master token still works
    assert_eq!(app.get("/ping").await.status, 200);
}

#[tokio::test]
async fn repair_replaces_token_and_persists() {
    let app = App::new();
    let c = start(&app).await;
    let t1 = pair(&app, &c, "sw").await.json()["token"].as_str().unwrap().to_string();
    let c = start(&app).await;
    let t2 = pair(&app, &c, "sw").await.json()["token"].as_str().unwrap().to_string();
    assert_ne!(t1, t2);
    assert_eq!(with(&app, &t1, "/ping").await.json()["error"], "device revoked");
    assert_eq!(with(&app, &t2, "/ping").await.status, 200);
    assert_eq!(basic_req(&app, "GET", "/devices").await.json()["devices"].as_array().unwrap().len(), 1);
    let app = app.restart(Opts::default());
    assert_eq!(with(&app, &t2, "/ping").await.status, 200);
    assert_eq!(with(&app, &t1, "/ping").await.json()["error"], "device revoked");
}

#[tokio::test]
async fn code_rules() {
    let app = App::new();
    // no code started
    assert_eq!(pair(&app, "123456", "sw").await.status, 403);
    // new code invalidates the older one
    let a = start(&app).await;
    let mut b = start(&app).await;
    while b == a {
        b = start(&app).await;
    }
    app.st.admin().store.advance_clock(61);
    assert_eq!(pair(&app, &a, "sw").await.status, 403);
    app.st.admin().store.advance_clock(61);
    assert_eq!(pair(&app, &b, "sw").await.status, 200);
    // expiry
    let c = start(&app).await;
    app.st.admin().store.advance_clock(601);
    assert_eq!(pair(&app, &c, "sw").await.status, 403);
    // device name rules / bad body
    let c = start(&app).await;
    for bad in ["", "   ", "a/b", "tab\there", &"x".repeat(33)] {
        assert_eq!(pair(&app, &c, bad).await.status, 400, "{bad:?}");
    }
    assert_eq!(app.send(Request::builder().method("POST").uri("/api/v2/pair"), b"{}".to_vec()).await.status, 400);
    assert_eq!(pair(&app, &c, &"x".repeat(32)).await.status, 200, "invalid names do not burn the code");
}

#[tokio::test]
async fn brute_force_guard() {
    let app = App::new();
    let code = start(&app).await;
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        assert_eq!(pair(&app, wrong, "sw").await.status, 403);
    }
    // 5 failures in a minute: everything is 429, even the right code
    assert_eq!(pair(&app, wrong, "sw").await.status, 429);
    assert_eq!(pair(&app, &code, "sw").await.status, 429);
    app.st.admin().store.advance_clock(61);
    // per-IP limit only (codes are not tied to the guesser): the right code works again
    assert_eq!(pair(&app, &code, "sw").await.status, 200);
}

#[tokio::test]
async fn devices_endpoints_need_basic_and_register_still_uses_api_auth() {
    let app = App::new();
    assert_eq!(app.send(Request::builder().uri("/api/v2/devices"), vec![]).await.status, 401);
    assert_eq!(app.send(Request::builder().method("DELETE").uri("/api/v2/devices/x"), vec![]).await.status, 401);
    // device token can register users (normal API auth)
    let c = start(&app).await;
    let tok = pair(&app, &c, "sw").await.json()["token"].as_str().unwrap().to_string();
    let r = app
        .send(Request::builder().method("POST").uri("/api/v2/devices/register").header("authorization", format!("Bearer {tok}")), serde_json::to_vec(&json!({"device":"sw","users":[{"uid":uid(1),"nickname":"A"}]})).unwrap())
        .await;
    assert_eq!(r.status, 200);
}
