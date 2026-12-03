//! `/api/v2/auth/*`: login, logout, registration, own account (DESIGN 9.1).

use crate::accounts::{Registration, Role, check_password_rules, hash_password};
use crate::app::{AppState, Auth, AuthKind, SESSION_COOKIE, WEB, authenticate, client_ip, jerr, json, secure_request};
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

async fn body<T: for<'de> Deserialize<'de>>(req: Request) -> Result<T, Response> {
    let b = axum::body::to_bytes(req.into_body(), 1 << 16).await.map_err(|_| jerr(StatusCode::BAD_REQUEST, "bad body"))?;
    serde_json::from_slice(&b).map_err(|e| jerr(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")))
}

fn session_cookie(token: &str, secure: bool, max_age: i64) -> HeaderValue {
    let s = format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{}", if secure { "; Secure" } else { "" });
    HeaderValue::from_str(&s).unwrap()
}

fn with_cookie(mut r: Response, c: HeaderValue) -> Response {
    r.headers_mut().append(header::SET_COOKIE, c);
    r
}

pub fn me_json(st: &AppState, a: &Auth) -> serde_json::Value {
    let u = st.accounts.get(&a.user.id).unwrap_or_else(|| a.user.clone());
    let t = st.tenant(&u.id).ok();
    let s = st.accounts.settings();
    json!({
        "user": u.public(),
        "usage": t.as_ref().map(|t| t.usage()).unwrap_or(0),
        "quota": st.accounts.quota_bytes(&u),
        "max_devices": st.accounts.max_devices(&u),
        "devices": t.as_ref().map(|t| t.pairing.list().len()).unwrap_or(0),
        "site_name": s.site_name,
        "public_url": st.cfg.public_url,
        "console_url": st.cfg.console_url,
        "auth": match &a.kind { AuthKind::Session(_) => "session", AuthKind::Basic => "basic", AuthKind::Device(_) => "device", AuthKind::Master => "master" },
        "version": crate::store::VERSION,
    })
}

pub async fn handle(st: Arc<AppState>, req: Request, rest: &str) -> Response {
    let m = req.method().clone();
    match (rest, &m) {
        ("/auth/config", &Method::GET) => {
            let s = st.accounts.settings();
            json(StatusCode::OK, json!({"site_name": s.site_name, "registration": s.registration, "version": crate::store::VERSION}))
        }
        ("/auth/login", &Method::POST) => login(st, req).await,
        ("/auth/register", &Method::POST) => register(st, req).await,
        ("/auth/logout", &Method::POST) => {
            let secure = secure_request(&st, &req);
            if let Some(t) = crate::app::cookie(req.headers(), SESSION_COOKIE) {
                st.accounts.end_session(t);
            }
            with_cookie(json(StatusCode::OK, json!({"ok":true})), session_cookie("", secure, 0))
        }
        _ => {
            let (auth, _t) = match authenticate(&st, &req, WEB).await {
                Ok(a) => a,
                Err(r) => return r,
            };
            match (rest, m) {
                ("/auth/me", Method::GET) => json(StatusCode::OK, me_json(&st, &auth)),
                ("/auth/me", Method::DELETE) => delete_me(st, req, auth).await,
                ("/auth/profile", Method::PUT) => {
                    #[derive(Deserialize)]
                    struct B {
                        display: String,
                    }
                    let b: B = match body(req).await {
                        Ok(b) => b,
                        Err(r) => return r,
                    };
                    let d: String = b.display.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(40).collect();
                    match st.accounts.update(&auth.user.id, |u| u.display = d) {
                        Ok(_) => json(StatusCode::OK, me_json(&st, &auth)),
                        Err(e) => jerr(StatusCode::BAD_REQUEST, &e.msg()),
                    }
                }
                ("/auth/password", Method::PUT) => change_password(st, req, auth).await,
                ("/auth/dav-password", Method::POST) => match st.accounts.new_dav_password(&auth.user.id) {
                    Ok(p) => {
                        st.accounts.audit("dav_password", &auth.user.username, "");
                        json(StatusCode::OK, json!({"password": p, "username": auth.user.username}))
                    }
                    Err(e) => jerr(StatusCode::BAD_REQUEST, &e.msg()),
                },
                _ => jerr(StatusCode::NOT_FOUND, "no such endpoint"),
            }
        }
    }
}

#[derive(Deserialize)]
struct Creds {
    username: String,
    password: String,
    #[serde(default)]
    invite: String,
}

async fn login(st: Arc<AppState>, req: Request) -> Response {
    let ip = client_ip(&st, &req);
    let secure = secure_request(&st, &req);
    let c: Creds = match body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = c.username.trim().to_lowercase();
    let (kip, kuser) = (format!("ip:{ip}"), format!("user:{name}"));
    if st.accounts.limited(&kip) || st.accounts.limited(&kuser) {
        return jerr(StatusCode::TOO_MANY_REQUESTS, "登录失败次数过多，请 10 分钟后再试");
    }
    let st2 = st.clone();
    let user = tokio::task::spawn_blocking(move || {
        let u = st2.accounts.by_name(&name)?;
        if st2.accounts.check_password(&u, &c.password) { Some(u) } else { None }
    })
    .await
    .ok()
    .flatten();
    let Some(user) = user else {
        st.accounts.fail(&kip);
        st.accounts.fail(&kuser);
        st.accounts.audit("login_fail", &kuser[5..], &ip);
        return jerr(StatusCode::UNAUTHORIZED, "用户名或密码错误");
    };
    if user.disabled {
        return jerr(StatusCode::FORBIDDEN, "账号已停用");
    }
    st.accounts.clear_fails(&kuser);
    let tok = st.accounts.new_session(&user.id);
    st.accounts.audit("login", &user.username, &ip);
    let a = Auth { user, kind: AuthKind::Session(tok.clone()) };
    with_cookie(json(StatusCode::OK, me_json(&st, &a)), session_cookie(&tok, secure, crate::accounts::SESSION_TTL))
}

async fn register(st: Arc<AppState>, req: Request) -> Response {
    let ip = client_ip(&st, &req);
    let secure = secure_request(&st, &req);
    let c: Creds = match body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let kip = format!("reg:{ip}");
    if st.accounts.limited(&kip) {
        return jerr(StatusCode::TOO_MANY_REQUESTS, "注册过于频繁，请稍后再试");
    }
    let mode = st.accounts.settings().registration;
    if mode == Registration::Closed {
        return jerr(StatusCode::FORBIDDEN, "本站未开放注册");
    }
    if let Err(e) = check_password_rules(&c.password) {
        return jerr(StatusCode::BAD_REQUEST, &e.msg());
    }
    if !crate::accounts::valid_username(&c.username.trim().to_lowercase()) {
        return jerr(StatusCode::BAD_REQUEST, "用户名需为 3-32 位小写字母、数字或 _ . -");
    }
    if st.accounts.by_name(&c.username).is_some() {
        return jerr(StatusCode::CONFLICT, "用户名已被使用");
    }
    if mode == Registration::Invite && !st.accounts.take_invite(&c.invite) {
        st.accounts.fail(&kip);
        return jerr(StatusCode::FORBIDDEN, "邀请码无效或已用完");
    }
    // registrations count toward a per-IP budget too (10 / 10 min)
    st.accounts.fail(&kip);
    let pw = c.password.clone();
    let hash = tokio::task::spawn_blocking(move || hash_password(&pw)).await.unwrap_or_default();
    let user = match st.accounts.create(&c.username, hash, Role::User) {
        Ok(u) => u,
        Err(e) => return jerr(StatusCode::CONFLICT, &e.msg()),
    };
    st.accounts.audit("register", &user.username, &format!("{ip} {}", if mode == Registration::Invite { "invite" } else { "open" }));
    let tok = st.accounts.new_session(&user.id);
    let a = Auth { user, kind: AuthKind::Session(tok.clone()) };
    with_cookie(json(StatusCode::OK, me_json(&st, &a)), session_cookie(&tok, secure, crate::accounts::SESSION_TTL))
}

async fn change_password(st: Arc<AppState>, req: Request, auth: Auth) -> Response {
    #[derive(Deserialize)]
    struct B {
        old: String,
        new: String,
    }
    let b: B = match body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Err(e) = check_password_rules(&b.new) {
        return jerr(StatusCode::BAD_REQUEST, &e.msg());
    }
    let st2 = st.clone();
    let uid = auth.user.id.clone();
    let res = tokio::task::spawn_blocking(move || {
        let u = st2.accounts.get(&uid)?;
        if !st2.accounts.check_password(&u, &b.old) {
            return None;
        }
        Some(hash_password(&b.new))
    })
    .await
    .ok()
    .flatten();
    let Some(hash) = res else { return jerr(StatusCode::FORBIDDEN, "当前密码不正确") };
    if let Err(e) = st.accounts.set_password(&auth.user.id, hash) {
        return jerr(StatusCode::BAD_REQUEST, &e.msg());
    }
    let keep = match &auth.kind {
        AuthKind::Session(t) => Some(t.as_str()),
        _ => None,
    };
    st.accounts.drop_sessions(&auth.user.id, keep);
    st.accounts.audit("password_change", &auth.user.username, "");
    json(StatusCode::OK, json!({"ok":true}))
}

async fn delete_me(st: Arc<AppState>, req: Request, auth: Auth) -> Response {
    #[derive(Deserialize)]
    struct B {
        password: String,
    }
    if auth.user.is_admin() {
        return jerr(StatusCode::FORBIDDEN, "管理员账号不能自行删除");
    }
    let b: B = match body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let st2 = st.clone();
    let u = auth.user.clone();
    let ok = tokio::task::spawn_blocking(move || st2.accounts.check_password(&u, &b.password)).await.unwrap_or(false);
    if !ok {
        return jerr(StatusCode::FORBIDDEN, "密码不正确");
    }
    match crate::admin::remove_account(&st, &auth.user.id) {
        Ok(_) => {
            st.accounts.audit("account_delete_self", &auth.user.username, "");
            with_cookie(json(StatusCode::OK, json!({"ok":true})), session_cookie("", false, 0))
        }
        Err(r) => r,
    }
}
