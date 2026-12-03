//! `/api/v2/admin/*` (role admin, DESIGN 9.2).

use crate::accounts::{Registration, Role, check_password_rules, hash_password};
use crate::app::{AppState, auth_of, jerr, json};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

async fn body<T: for<'de> Deserialize<'de>>(req: Request) -> Result<T, Response> {
    let b = axum::body::to_bytes(req.into_body(), 1 << 16).await.map_err(|_| jerr(StatusCode::BAD_REQUEST, "bad body"))?;
    let b = if b.iter().all(|c| c.is_ascii_whitespace()) { &b"{}"[..] } else { &b[..] };
    serde_json::from_slice(b).map_err(|e| jerr(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")))
}

/// Deletes an account: data folder to `trash/users/<id>-<date>/`, then the record.
pub fn remove_account(st: &AppState, id: &str) -> Result<(), Response> {
    let Some(u) = st.accounts.get(id) else { return Err(jerr(StatusCode::NOT_FOUND, "user not found")) };
    if u.is_admin() && st.accounts.users().iter().filter(|x| x.is_admin() && !x.disabled).count() <= 1 {
        return Err(jerr(StatusCode::FORBIDDEN, "the last admin cannot be deleted"));
    }
    let src = st.cfg.data.join("users").join(id);
    if src.exists() {
        let date = chrono::DateTime::from_timestamp(st.now(), 0).unwrap_or_default().format("%Y-%m-%d").to_string();
        let dir = st.cfg.data.join("trash").join("users");
        std::fs::create_dir_all(&dir).map_err(|e| jerr(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
        let mut dest = dir.join(format!("{id}-{date}"));
        let mut n = 2;
        while dest.exists() {
            dest = dir.join(format!("{id}.{n}-{date}"));
            n += 1;
        }
        std::fs::rename(&src, &dest).map_err(|e| jerr(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    }
    st.forget_tenant(id);
    st.accounts.delete(id).map_err(|e| jerr(StatusCode::FORBIDDEN, &e.msg()))?;
    Ok(())
}

fn user_row(st: &AppState, u: &crate::accounts::User) -> Value {
    let mut v = u.public();
    if let Ok(t) = st.tenant(&u.id) {
        let now = st.now();
        let devices = t.pairing.list();
        let play30: i64 = t.play.sessions().iter().filter(|s| s.end >= now - 30 * 86400).map(|s| s.secs).sum();
        let (groups, _) = t.store.profiles();
        let last_seen = devices.iter().map(|d| d.last_seen).max().unwrap_or(0);
        v["usage"] = t.usage().into();
        v["devices"] = devices.len().into();
        v["device_last_seen"] = last_seen.into();
        v["groups"] = groups.len().into();
        v["titles"] = t.store.list_heads(None).iter().map(|h| h.title.clone()).collect::<std::collections::BTreeSet<_>>().len().into();
        v["play_30d"] = play30.into();
    }
    v["quota_bytes"] = st.accounts.quota_bytes(u).into();
    v
}

pub async fn handle(st: Arc<AppState>, req: Request, rest: &str) -> Response {
    let me = auth_of(&req).map(|a| a.user.username).unwrap_or_default();
    let segs: Vec<String> = rest.trim_matches('/').split('/').skip(1).filter(|s| !s.is_empty()).map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().to_string()).collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let m = req.method().clone();
    match (segs.as_slice(), m) {
        (["overview"], Method::GET) => {
            let st2 = st.clone();
            let v = tokio::task::spawn_blocking(move || {
                let now = st2.now();
                let users = st2.accounts.users();
                let mut storage = 0u64;
                let mut devices = 0usize;
                let mut active = 0usize;
                let mut play7 = 0i64;
                for u in &users {
                    let Ok(t) = st2.tenant(&u.id) else { continue };
                    storage += t.usage();
                    let ds = t.pairing.list();
                    devices += ds.len();
                    let seen = ds.iter().map(|d| d.last_seen).max().unwrap_or(0).max(u.last_login);
                    if now - seen < 7 * 86400 {
                        active += 1;
                    }
                    play7 += t.play.sessions().iter().filter(|s| s.end >= now - 7 * 86400).map(|s| s.secs).sum::<i64>();
                }
                json!({
                    "users": users.len(), "admins": users.iter().filter(|u| u.is_admin()).count(),
                    "disabled": users.iter().filter(|u| u.disabled).count(), "active_7d": active,
                    "devices": devices, "storage": storage, "sessions": st2.accounts.session_count(),
                    "play_7d": play7, "version": crate::store::VERSION, "started": st2.started, "now": now,
                    "library": st2.library.status(), "settings": st2.accounts.settings(),
                    "data_dir": st2.cfg.data.display().to_string(), "keep": st2.cfg.keep, "max_bytes": st2.cfg.max_bytes,
                    "public_url": st2.cfg.public_url,
                })
            })
            .await
            .unwrap_or(Value::Null);
            json(StatusCode::OK, v)
        }
        (["users"], Method::GET) => {
            let st2 = st.clone();
            let v = tokio::task::spawn_blocking(move || st2.accounts.users().iter().map(|u| user_row(&st2, u)).collect::<Vec<_>>()).await.unwrap_or_default();
            json(StatusCode::OK, json!({"users": v}))
        }
        (["users"], Method::POST) => {
            #[derive(Deserialize)]
            struct B {
                username: String,
                password: String,
                #[serde(default)]
                role: Option<Role>,
                #[serde(default)]
                quota_mb: Option<u64>,
            }
            let b: B = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            if let Err(e) = check_password_rules(&b.password) {
                return jerr(StatusCode::BAD_REQUEST, &e.msg());
            }
            let pw = b.password.clone();
            let hash = tokio::task::spawn_blocking(move || hash_password(&pw)).await.unwrap_or_default();
            match st.accounts.create(&b.username, hash, b.role.unwrap_or(Role::User)) {
                Ok(u) => {
                    let u = if let Some(q) = b.quota_mb { st.accounts.update(&u.id, |x| x.quota_mb = q).unwrap_or(u) } else { u };
                    st.accounts.audit("user_create", &me, &u.username);
                    json(StatusCode::OK, user_row(&st, &u))
                }
                Err(e) => jerr(if matches!(e, crate::accounts::AccError::Conflict(_)) { StatusCode::CONFLICT } else { StatusCode::BAD_REQUEST }, &e.msg()),
            }
        }
        (["users", id], Method::PUT) => {
            #[derive(Deserialize)]
            struct B {
                display: Option<String>,
                role: Option<Role>,
                disabled: Option<bool>,
                quota_mb: Option<u64>,
                max_devices: Option<u32>,
                password: Option<String>,
            }
            let id = id.to_string();
            let b: B = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let hash = match &b.password {
                Some(p) => {
                    if let Err(e) = check_password_rules(p) {
                        return jerr(StatusCode::BAD_REQUEST, &e.msg());
                    }
                    let p = p.clone();
                    Some(tokio::task::spawn_blocking(move || hash_password(&p)).await.unwrap_or_default())
                }
                None => None,
            };
            let res = st.accounts.update(&id, |u| {
                if let Some(d) = &b.display {
                    u.display = d.chars().filter(|c| !c.is_control()).take(40).collect();
                }
                if let Some(r) = &b.role {
                    u.role = r.clone();
                }
                if let Some(d) = b.disabled {
                    u.disabled = d;
                }
                if let Some(q) = b.quota_mb {
                    u.quota_mb = q;
                }
                if let Some(m) = b.max_devices {
                    u.max_devices = m;
                }
                if let Some(h) = &hash {
                    u.pw = h.clone();
                    u.env_password = false;
                }
            });
            match res {
                Ok(u) => {
                    if hash.is_some() {
                        st.accounts.drop_sessions(&u.id, None);
                    }
                    if let Ok(t) = st.tenant(&u.id) {
                        t.set_limits(st.accounts.quota_bytes(&u), st.accounts.max_devices(&u));
                    }
                    let what: Vec<&str> = [
                        b.role.as_ref().map(|_| "role"),
                        b.disabled.map(|_| "disabled"),
                        b.quota_mb.map(|_| "quota"),
                        b.max_devices.map(|_| "max_devices"),
                        hash.as_ref().map(|_| "password"),
                        b.display.as_ref().map(|_| "display"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    st.accounts.audit("user_update", &me, &format!("{} {}", u.username, what.join(",")));
                    json(StatusCode::OK, user_row(&st, &u))
                }
                Err(crate::accounts::AccError::NotFound) => jerr(StatusCode::NOT_FOUND, "user not found"),
                Err(e) => jerr(StatusCode::FORBIDDEN, &e.msg()),
            }
        }
        (["users", id], Method::DELETE) => {
            #[derive(Deserialize)]
            struct B {
                #[serde(default)]
                confirm: String,
            }
            let id = id.to_string();
            let self_id = auth_of(&req).map(|a| a.user.id).unwrap_or_default();
            let b: B = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let Some(u) = st.accounts.get(&id) else { return jerr(StatusCode::NOT_FOUND, "user not found") };
            if id == self_id {
                return jerr(StatusCode::FORBIDDEN, "you cannot delete your own account here");
            }
            if b.confirm.trim().to_lowercase() != u.username {
                return jerr(StatusCode::BAD_REQUEST, "confirm must be the username");
            }
            match remove_account(&st, &id) {
                Ok(()) => {
                    st.accounts.audit("user_delete", &me, &u.username);
                    json(StatusCode::OK, json!({"ok":true}))
                }
                Err(r) => r,
            }
        }
        (["settings"], Method::GET) => json(StatusCode::OK, settings_json(&st)),
        (["settings"], Method::PUT) => {
            #[derive(Deserialize)]
            struct B {
                registration: Option<Registration>,
                default_quota_mb: Option<u64>,
                default_max_devices: Option<u32>,
                site_name: Option<String>,
                /// "" = back to SAVESYNC_TITLEDB
                titledb: Option<String>,
            }
            let b: B = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let mut s = st.accounts.settings();
            if let Some(r) = b.registration {
                s.registration = r;
            }
            if let Some(q) = b.default_quota_mb {
                s.default_quota_mb = q;
            }
            if let Some(d) = b.default_max_devices {
                s.default_max_devices = d;
            }
            if let Some(n) = b.site_name {
                let n: String = n.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(40).collect();
                s.site_name = if n.is_empty() { "囤囤鼠".into() } else { n };
            }
            if let Some(t) = b.titledb {
                let t = t.trim().to_string();
                s.titledb = if t.is_empty() { None } else { Some(t) };
            }
            st.library.set_regions(s.titledb.as_deref().unwrap_or(&st.cfg.titledb));
            st.accounts.set_settings(s);
            for t in st.loaded_tenants() {
                if let Some(u) = st.accounts.get(&t.id) {
                    t.set_limits(st.accounts.quota_bytes(&u), st.accounts.max_devices(&u));
                }
            }
            st.accounts.audit("settings", &me, "");
            json(StatusCode::OK, settings_json(&st))
        }
        (["invites"], Method::GET) => json(StatusCode::OK, json!({"invites": st.accounts.invites()})),
        (["invites"], Method::POST) => {
            #[derive(Deserialize)]
            struct B {
                #[serde(default = "one")]
                uses: u32,
                #[serde(default = "seven")]
                days: u32,
                #[serde(default)]
                note: String,
            }
            fn one() -> u32 {
                1
            }
            fn seven() -> u32 {
                7
            }
            let b: B = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let inv = st.accounts.create_invite(b.uses, b.days, &b.note, &me);
            st.accounts.audit("invite_create", &me, &format!("{} uses, {} days", inv.uses_left, b.days));
            json(StatusCode::OK, serde_json::to_value(inv).unwrap())
        }
        (["invites", code], Method::DELETE) => {
            if st.accounts.delete_invite(code) {
                st.accounts.audit("invite_delete", &me, "");
                json(StatusCode::OK, json!({"ok":true}))
            } else {
                jerr(StatusCode::NOT_FOUND, "invite not found")
            }
        }
        (["library"], Method::GET) => {
            let mut v = json!({"status": st.library.status(), "regions": st.library.regions()});
            let known = st.library.known();
            let list: Vec<Value> = known
                .iter()
                .map(|t| {
                    let i = st.library.info(t, "");
                    json!({"title": t, "name": i["name"], "scraped": i["scraped"], "console_name": i["console_name"], "has_icon": i["has_icon"], "override": i["override"], "publisher": i["publisher"]})
                })
                .collect();
            v["titles"] = Value::Array(list);
            json(StatusCode::OK, v)
        }
        (["library", "refresh"], Method::POST) => {
            let st2 = st.clone();
            tokio::spawn(async move {
                let s3 = st2.clone();
                let wanted = tokio::task::spawn_blocking(move || s3.wanted_titles()).await.unwrap_or_default();
                st2.library.clone().refresh(wanted, true).await;
            });
            st.accounts.audit("library_refresh", &me, "");
            json(StatusCode::ACCEPTED, json!({"ok":true}))
        }
        (["library", t], Method::PUT) => {
            let t = t.to_lowercase();
            if !crate::store::valid_title(&t) {
                return jerr(StatusCode::BAD_REQUEST, "invalid title");
            }
            let v: Value = match body(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let o: crate::library::Scraped = match serde_json::from_value(v) {
                Ok(o) => o,
                Err(e) => return jerr(StatusCode::BAD_REQUEST, &e.to_string()),
            };
            let empty = o == crate::library::Scraped::default();
            st.library.set_override(&t, if empty { None } else { Some(o) });
            st.accounts.audit("library_override", &me, &t);
            json(StatusCode::OK, st.library.info(&t, ""))
        }
        (["audit"], Method::GET) => {
            let limit = req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("limit="))).and_then(|v| v.parse::<usize>().ok()).unwrap_or(100).clamp(1, 1000);
            json(StatusCode::OK, serde_json::to_value(st.accounts.audit.recent(limit)).unwrap())
        }
        _ => jerr(StatusCode::NOT_FOUND, "no such endpoint"),
    }
}

fn settings_json(st: &AppState) -> Value {
    let s = st.accounts.settings();
    let mut v = serde_json::to_value(&s).unwrap();
    v["titledb_effective"] = st.library.regions().join(",").into();
    v["titledb_env"] = st.cfg.titledb.clone().into();
    v
}
