//! DESIGN 9.1 / 9.2: accounts, sessions, tenants, admin.
mod common;
use axum::http::Request;
use common::*;
use serde_json::{Value, json};

const DEV_A: &str = "switch-a";

/// A logged-in browser: session cookie.
struct Web {
    cookie: String,
}

async fn login(app: &App, user: &str, pass: &str) -> Result<Web, Resp> {
    let r = app.send(Request::builder().method("POST").uri("/api/v2/auth/login").header("content-type", "application/json"), serde_json::to_vec(&json!({"username":user,"password":pass})).unwrap()).await;
    if r.status != 200 {
        return Err(r);
    }
    let c = r.hdr("set-cookie");
    assert!(c.contains("HttpOnly") && c.contains("SameSite=Lax"), "{c}");
    Ok(Web { cookie: c.split(';').next().unwrap().to_string() })
}

impl Web {
    async fn req(&self, app: &App, method: &str, path: &str, body: Option<Value>) -> Resp {
        let b = Request::builder().method(method).uri(format!("/api/v2{path}")).header("cookie", &self.cookie).header("x-savesync", "1");
        app.send(b, body.map(|v| serde_json::to_vec(&v).unwrap()).unwrap_or_default()).await
    }
}

fn basic_for(u: &str, p: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")))
}

async fn admin_web(app: &App) -> Web {
    login(app, USER, PASS).await.unwrap_or_else(|r| panic!("admin login: {} {}", r.status, r.text()))
}

async fn create_user(app: &App, name: &str, pass: &str) -> String {
    let r = app.admin("POST", "/admin/users", Some(json!({"username":name,"password":pass}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

/// Pairs a console for a web user; returns its token.
async fn pair_for(app: &App, w: &Web, device: &str) -> String {
    let code = w.req(app, "POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":code,"device":device})).unwrap()).await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["token"].as_str().unwrap().to_string()
}

async fn tok_req(app: &App, tok: &str, method: &str, path: &str, device: &str, body: Vec<u8>) -> Resp {
    let b = Request::builder().method(method).uri(format!("/api/v2{path}")).header("authorization", format!("Bearer {tok}")).header("x-device", device);
    app.send(b, body).await
}

#[tokio::test]
async fn migration_moves_legacy_data_and_keeps_old_credentials() {
    // a pre-accounts data root: built by a server, then flattened back to the old layout
    let app = App::new();
    let g = app.register(DEV_A, &[(&uid(1), "Wil")]).await.remove(0);
    let z = build_zip(TITLE, uid_bytes(1), &[("s.bin", b"one")]);
    assert_eq!(app.upload(&g, &title_hex(TITLE), &z, 0, DEV_A).await.status, 200);
    let old = tempfile::tempdir().unwrap();
    let copy = |from: &std::path::Path, to: &std::path::Path| {
        let st = std::process::Command::new("cp").arg("-R").arg(format!("{}/.", from.display())).arg(to).status().unwrap();
        assert!(st.success());
    };
    copy(&app.data(), old.path());
    assert!(old.path().join("profiles.json").exists() && !old.path().join("accounts.json").exists());
    let (router, st) = savesync_server::build(config(old.path(), &Opts::default())).unwrap();
    let app2 = App { router, st, dir: old };
    // legacy entries moved into users/<admin>/
    assert!(!app2.root().join("profiles.json").exists());
    assert!(app2.root().join("users").join(&app2.st.admin().id).join("saves").exists());
    // master token, env Basic, data all still there
    assert_eq!(app2.get("/saves").await.json().as_array().unwrap().len(), 1);
    assert_eq!(app2.admin("GET", "/saves", None).await.status, 200);
    let admin = app2.st.accounts.legacy_owner().unwrap();
    assert!(admin.is_admin() && admin.env_password && admin.username == USER);
    // a second start does not migrate again
    let app3 = app2.restart(Opts::default());
    assert_eq!(app3.get("/saves").await.json().as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn login_session_csrf_logout() {
    let app = App::new();
    assert_eq!(login(&app, USER, "wrong").await.err().unwrap().status, 401);
    let w = admin_web(&app).await;
    let me = w.req(&app, "GET", "/auth/me", None).await;
    assert_eq!(me.status, 200);
    assert_eq!(me.json()["user"]["role"], "admin");
    // cookie works for the API; mutations need X-SaveSync
    assert_eq!(w.req(&app, "GET", "/saves", None).await.status, 200);
    let r = app.send(Request::builder().method("POST").uri("/api/v2/groups").header("cookie", &w.cookie), serde_json::to_vec(&json!({"name":"x"})).unwrap()).await;
    assert_eq!(r.status, 403, "no CSRF header");
    assert_eq!(w.req(&app, "POST", "/groups", Some(json!({"name":"x"}))).await.status, 200);
    // the cookie does not open WebDAV (Basic only)
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/").header("cookie", &w.cookie), vec![]).await;
    assert_eq!(r.status, 401);
    // sessions survive a restart
    let app = app.restart(Opts::default());
    assert_eq!(w.req(&app, "GET", "/auth/me", None).await.status, 200);
    assert_eq!(w.req(&app, "POST", "/auth/logout", None).await.status, 200);
    assert_eq!(w.req(&app, "GET", "/auth/me", None).await.status, 401);
}

#[tokio::test]
async fn login_rate_limit() {
    let app = App::new();
    for _ in 0..10 {
        assert_eq!(login(&app, "nobody", "x").await.err().unwrap().status, 401);
    }
    assert_eq!(login(&app, USER, PASS).await.err().unwrap().status, 429, "same IP is limited");
    app.st.clock.advance(601);
    assert!(login(&app, USER, PASS).await.is_ok());
}

#[tokio::test]
async fn registration_modes_and_invites() {
    let app = App::new();
    let reg = |u: &'static str, inv: &'static str| {
        let app = &app;
        async move { app.send(Request::builder().method("POST").uri("/api/v2/auth/register"), serde_json::to_vec(&json!({"username":u,"password":"password123","invite":inv})).unwrap()).await }
    };
    let cfg = app.send(Request::builder().uri("/api/v2/auth/config"), vec![]).await.json();
    assert_eq!(cfg["registration"], "closed");
    assert_eq!(reg("alice", "").await.status, 403);
    assert_eq!(app.admin("PUT", "/admin/settings", Some(json!({"registration":"open"}))).await.status, 200);
    let r = reg("alice", "").await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(r.hdr("set-cookie").starts_with("ss_session="));
    assert_eq!(r.json()["user"]["role"], "user");
    assert_eq!(reg("alice", "").await.status, 409, "taken");
    assert_eq!(reg("Bad Name", "").await.status, 400);
    // invite mode
    app.admin("PUT", "/admin/settings", Some(json!({"registration":"invite"}))).await;
    assert_eq!(reg("bob", "").await.status, 403);
    let inv = app.admin("POST", "/admin/invites", Some(json!({"uses":1,"days":3}))).await.json();
    let code: &'static str = Box::leak(inv["code"].as_str().unwrap().to_lowercase().into_boxed_str());
    assert_eq!(reg("bob", code).await.status, 200, "codes are case-insensitive");
    assert_eq!(reg("carol", code).await.status, 403, "used up");
    assert_eq!(app.admin("GET", "/admin/invites", None).await.json()["invites"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn tenants_are_isolated() {
    let app = App::new();
    create_user(&app, "alice", "alice-pass-1").await;
    let a = login(&app, "alice", "alice-pass-1").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    // admin data
    let g = app.register(DEV_A, &[(&uid(1), "Wil")]).await.remove(0);
    let z = build_zip(TITLE, uid_bytes(1), &[("s.bin", b"admin")]);
    assert_eq!(app.upload(&g, &title_hex(TITLE), &z, 0, DEV_A).await.status, 200);
    // alice sees nothing of it
    assert_eq!(a.req(&app, "GET", "/saves", None).await.json().as_array().unwrap().len(), 0);
    assert_eq!(a.req(&app, "GET", "/groups", None).await.json().as_array().unwrap().len(), 0);
    assert_eq!(a.req(&app, "GET", &format!("/saves/{g}/{}", title_hex(TITLE)), None).await.status, 404);
    // alice pairs her console: token carries her id and lands in her tenant
    let tok = pair_for(&app, &a, "Alice Switch").await;
    let alice_id = app.st.accounts.by_name("alice").unwrap().id;
    assert!(tok.starts_with(&format!("{alice_id}.")));
    let body = serde_json::to_vec(&json!({"device":"Alice Switch","users":[{"uid":uid(9),"nickname":"Al"}]})).unwrap();
    let r = tok_req(&app, &tok, "POST", "/devices/register", "Alice Switch", body).await;
    assert_eq!(r.status, 200);
    let ag = r.json()["map"][0]["profile"].as_str().unwrap().to_string();
    let z2 = build_zip(TITLE, uid_bytes(9), &[("s.bin", b"alice")]);
    let r = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v2/saves/{ag}/{}/data", title_hex(TITLE)))
                .header("authorization", format!("Bearer {tok}"))
                .header("x-device", "Alice Switch")
                .header("x-save-sha256", sha_hex(&z2.bytes))
                .header("x-save-content", &z2.content)
                .header("x-save-base-rev", "0"),
            z2.bytes.clone(),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(a.req(&app, "GET", "/saves", None).await.json().as_array().unwrap().len(), 1);
    // admin's view is unchanged; alice's token cannot read admin saves
    assert_eq!(app.get("/saves").await.json().as_array().unwrap().len(), 1);
    assert_eq!(tok_req(&app, &tok, "GET", &format!("/saves/{g}/{}", title_hex(TITLE)), "x", vec![]).await.status, 404);
    // WebDAV: alice with her login sees only her folder contents
    let r = app.send(Request::builder().method("PROPFIND").uri(format!("/dav/{}/", title_hex(TITLE).to_uppercase())).header("authorization", basic_for("alice", "alice-pass-1")).header("depth", "1"), vec![]).await;
    assert_eq!(r.status, 207);
    let names: Vec<String> = jksv_parse(&r.text()).into_iter().filter(|e| !e.1).map(|e| href_name(&e.0)).collect();
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("Alice Switch · Al"), "{names:?}");
    // a forged token with alice's prefix and admin's device hash does not work
    assert_eq!(tok_req(&app, &format!("{alice_id}.{}", "0".repeat(64)), "GET", "/ping", "x", vec![]).await.status, 401);
    // WebDAV password
    let p = a.req(&app, "POST", "/auth/dav-password", None).await.json()["password"].as_str().unwrap().to_string();
    let r = app.send(Request::builder().method("PROPFIND").uri("/dav/").header("authorization", basic_for("alice", &p)).header("depth", "1"), vec![]).await;
    assert_eq!(r.status, 207);
}

#[tokio::test]
async fn pairing_codes_find_their_tenant() {
    let app = App::new();
    create_user(&app, "bob", "bob-pass-12").await;
    let b = login(&app, "bob", "bob-pass-12").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    let w = admin_web(&app).await;
    let ca = w.req(&app, "POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    let cb = b.req(&app, "POST", "/pair/start", None).await.json()["code"].as_str().unwrap().to_string();
    assert_ne!(ca, cb);
    let r = app.send(Request::builder().method("POST").uri("/api/v2/pair"), serde_json::to_vec(&json!({"code":cb,"device":"B1"})).unwrap()).await;
    assert!(r.json()["token"].as_str().unwrap().starts_with(&app.st.accounts.by_name("bob").unwrap().id));
    assert_eq!(b.req(&app, "GET", "/devices", None).await.json()["devices"].as_array().unwrap().len(), 1);
    assert_eq!(w.req(&app, "GET", "/devices", None).await.json()["devices"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn disabled_user_and_quota_and_device_limit() {
    let app = App::new();
    let id = create_user(&app, "carol", "carol-pass-1").await;
    let c = login(&app, "carol", "carol-pass-1").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    let tok = pair_for(&app, &c, "C1").await;
    // device limit
    app.admin("PUT", &format!("/admin/users/{id}"), Some(json!({"max_devices":1}))).await;
    assert_eq!(c.req(&app, "POST", "/pair/start", None).await.status, 403);
    // quota: 1 MiB
    app.admin("PUT", &format!("/admin/users/{id}"), Some(json!({"quota_mb":1}))).await;
    let body = serde_json::to_vec(&json!({"device":"C1","users":[{"uid":uid(3),"nickname":"C"}]})).unwrap();
    let g = tok_req(&app, &tok, "POST", "/devices/register", "C1", body).await.json()["map"][0]["profile"].as_str().unwrap().to_string();
    let big: Vec<u8> = (0..1_200_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let z = build_zip_with(Some(&default_meta(TITLE, uid_bytes(3))), &[("big.bin", &big)], &[], false);
    let r = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v2/saves/{g}/{}/data", title_hex(TITLE)))
                .header("authorization", format!("Bearer {tok}"))
                .header("x-device", "C1")
                .header("x-save-sha256", sha_hex(&z.bytes))
                .header("x-save-content", &z.content)
                .header("x-save-base-rev", "0"),
            z.bytes.clone(),
        )
        .await;
    assert_eq!(r.status, 413);
    assert_eq!(r.json()["error"], "storage quota exceeded");
    // disable: every credential stops working
    let r = app.admin("PUT", &format!("/admin/users/{id}"), Some(json!({"disabled":true}))).await;
    assert_eq!(r.status, 200);
    assert_eq!(tok_req(&app, &tok, "GET", "/ping", "C1", vec![]).await.status, 401);
    assert_eq!(c.req(&app, "GET", "/auth/me", None).await.status, 401);
    let r = app.send(Request::builder().uri("/api/v2/saves").header("authorization", basic_for("carol", "carol-pass-1")), vec![]).await;
    assert_eq!(r.status, 401);
    assert_eq!(login(&app, "carol", "carol-pass-1").await.err().unwrap().status, 403);
}

#[tokio::test]
async fn admin_endpoints_and_last_admin() {
    let app = App::new();
    let id = create_user(&app, "dave", "dave-pass-12").await;
    let d = login(&app, "dave", "dave-pass-12").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    assert_eq!(d.req(&app, "GET", "/admin/users", None).await.status, 403);
    let admin_id = app.st.admin().id.clone();
    let r = app.admin("PUT", &format!("/admin/users/{admin_id}"), Some(json!({"role":"user"}))).await;
    assert_eq!(r.status, 403, "last admin");
    assert_eq!(app.admin("PUT", &format!("/admin/users/{admin_id}"), Some(json!({"disabled":true}))).await.status, 403);
    // promote dave, then the old admin may be demoted
    assert_eq!(app.admin("PUT", &format!("/admin/users/{id}"), Some(json!({"role":"admin"}))).await.status, 200);
    assert_eq!(d.req(&app, "GET", "/admin/users", None).await.status, 200);
    let users = app.admin("GET", "/admin/users", None).await.json();
    assert_eq!(users["users"].as_array().unwrap().len(), 2);
    let ov = app.admin("GET", "/admin/overview", None).await.json();
    assert_eq!(ov["users"], 2);
    assert_eq!(ov["admins"], 2);
    // reset password logs the user out
    assert_eq!(app.admin("PUT", &format!("/admin/users/{id}"), Some(json!({"password":"new-pass-123"}))).await.status, 200);
    assert_eq!(d.req(&app, "GET", "/auth/me", None).await.status, 401);
    assert!(login(&app, "dave", "new-pass-123").await.is_ok());
    // audit
    let audit = app.admin("GET", "/admin/audit", None).await.json();
    assert!(audit.as_array().unwrap().iter().any(|e| e["kind"] == "user_update"));
}

#[tokio::test]
async fn user_delete_moves_data_to_trash() {
    let app = App::new();
    let id = create_user(&app, "erin", "erin-pass-12").await;
    let e = login(&app, "erin", "erin-pass-12").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    e.req(&app, "POST", "/groups", Some(json!({"name":"mine"}))).await;
    assert!(app.root().join("users").join(&id).join("profiles.json").exists());
    assert_eq!(app.admin("DELETE", &format!("/admin/users/{id}"), Some(json!({"confirm":"nope"}))).await.status, 400);
    assert_eq!(app.admin("DELETE", &format!("/admin/users/{id}"), Some(json!({"confirm":"erin"}))).await.status, 200);
    assert!(!app.root().join("users").join(&id).exists());
    let trash: Vec<_> = std::fs::read_dir(app.root().join("trash").join("users")).unwrap().flatten().collect();
    assert_eq!(trash.len(), 1);
    assert_eq!(e.req(&app, "GET", "/auth/me", None).await.status, 401);
    // purged after 30 days
    app.st.clock.advance(32 * 86400);
    app.st.maintenance();
    assert_eq!(std::fs::read_dir(app.root().join("trash").join("users")).unwrap().count(), 0);
}

#[tokio::test]
async fn change_password_and_self_delete() {
    let app = App::new();
    create_user(&app, "frank", "frank-pass-1").await;
    let f = login(&app, "frank", "frank-pass-1").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    let f2 = login(&app, "frank", "frank-pass-1").await.unwrap_or_else(|r| panic!("login: {} {}", r.status, r.text()));
    assert_eq!(f.req(&app, "PUT", "/auth/password", Some(json!({"old":"bad","new":"frank-pass-2"}))).await.status, 403);
    assert_eq!(f.req(&app, "PUT", "/auth/password", Some(json!({"old":"frank-pass-1","new":"short"}))).await.status, 400);
    assert_eq!(f.req(&app, "PUT", "/auth/password", Some(json!({"old":"frank-pass-1","new":"frank-pass-2"}))).await.status, 200);
    assert_eq!(f.req(&app, "GET", "/auth/me", None).await.status, 200, "own session kept");
    assert_eq!(f2.req(&app, "GET", "/auth/me", None).await.status, 401, "other sessions dropped");
    // admin's env password changes too: after a UI password change the env one stops working
    let w = admin_web(&app).await;
    assert_eq!(w.req(&app, "PUT", "/auth/password", Some(json!({"old":PASS,"new":"brand-new-admin"}))).await.status, 200);
    assert_eq!(login(&app, USER, PASS).await.err().unwrap().status, 401);
    assert!(login(&app, USER, "brand-new-admin").await.is_ok());
    // self delete (non-admin)
    assert_eq!(f.req(&app, "DELETE", "/auth/me", Some(json!({"password":"frank-pass-2"}))).await.status, 200);
    assert!(app.st.accounts.by_name("frank").is_none());
}
