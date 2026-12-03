//! `/api/v2` game library, play time and collections (DESIGN 9.3, 9.4).

use crate::app::{AppState, AuthKind, auth_of, is_web, jerr, json};
use crate::playtime::{Session, Total, Tz, Verdict, member_title_secs, split_span};
use crate::store::{valid_title, valid_uid};
use crate::tenant::Tenant;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub fn claims(rest: &str) -> bool {
    rest.starts_with("/titles/") || rest == "/library" || rest.starts_with("/library/") || rest.starts_with("/playtime/") || rest == "/collections" || rest.starts_with("/collections/")
}

fn q(req: &Request, key: &str) -> Option<String> {
    req.uri().query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| percent_encoding::percent_decode_str(v).decode_utf8_lossy().to_string())
    })
}

fn qi(req: &Request, key: &str) -> Option<i64> {
    q(req, key).and_then(|v| v.parse().ok())
}

async fn body<T: for<'de> Deserialize<'de>>(req: Request, max: usize) -> Result<T, Response> {
    let b = axum::body::to_bytes(req.into_body(), max).await.map_err(|_| jerr(StatusCode::PAYLOAD_TOO_LARGE, "body too big"))?;
    serde_json::from_slice(&b).map_err(|e| jerr(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}")))
}

fn need_web(req: &Request) -> Result<(), Response> {
    if is_web(req) { Ok(()) } else { Err(jerr(StatusCode::FORBIDDEN, "this needs the web login")) }
}

/// Device name of a console request: token's device, else `X-Device`.
fn device_of(req: &Request) -> Option<String> {
    if let Some(AuthKind::Device(d)) = auth_of(req).map(|a| a.kind) {
        return Some(d);
    }
    req.headers().get("x-device").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).filter(|s| crate::pairing::valid_device_name(s))
}

fn io_err(e: std::io::Error) -> Response {
    jerr(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())
}

/// Starts a titledb re-parse (no download) when unseen base titles appear.
fn note_titles(st: &Arc<AppState>, titles: &[String]) {
    let known = st.library.known();
    if !titles.iter().any(|t| crate::library::is_base_title(t) && !known.contains(t)) {
        // also console-reported titles never scraped
        if !titles.iter().any(|t| st.library.entry(t).is_some_and(|e| e.scraped_at == 0 && crate::library::is_base_title(t))) {
            return;
        }
    }
    let st2 = st.clone();
    tokio::spawn(async move {
        let s3 = st2.clone();
        let wanted = tokio::task::spawn_blocking(move || s3.wanted_titles()).await.unwrap_or_default();
        if st2.library.needs_reparse(&wanted) {
            st2.library.clone().refresh(wanted, false).await;
        }
    });
}

pub async fn handle(st: Arc<AppState>, t: Arc<Tenant>, req: Request, rest: &str) -> Response {
    let segs: Vec<String> = rest.trim_matches('/').split('/').filter(|s| !s.is_empty()).map(String::from).collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    let m = req.method().clone();
    match (segs.as_slice(), m) {
        (["titles", title], Method::PUT) => put_title(st, t, req, &title.to_lowercase()).await,
        (["titles", title, "icon"], Method::PUT) => {
            let title = title.to_lowercase();
            let Ok(b) = axum::body::to_bytes(req.into_body(), crate::library::MAX_ICON + 1).await else { return jerr(StatusCode::PAYLOAD_TOO_LARGE, "icon too big") };
            match st.library.set_console_icon(&title, &b) {
                Ok(()) => {
                    note_titles(&st, std::slice::from_ref(&title));
                    json(StatusCode::OK, json!({"ok":true}))
                }
                Err(e) => jerr(StatusCode::BAD_REQUEST, &e),
            }
        }
        (["titles", ..], _) => crate::api::handle(t, req, rest).await,
        (["library", "missing"], Method::POST) => {
            #[derive(Deserialize)]
            struct B {
                titles: Vec<String>,
            }
            let b: B = match body(req, 1 << 18).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let list: Vec<String> = b.titles.into_iter().take(2000).map(|s| s.to_lowercase()).collect();
            note_titles(&st, &list);
            json(StatusCode::OK, json!({"icons": st.library.missing_icons(&list)}))
        }
        (["library"], Method::GET) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let tzo = qi(&req, "tzo").unwrap_or(0);
            let st2 = st.clone();
            let v = tokio::task::spawn_blocking(move || library_list(&st2, &t, tzo)).await.unwrap_or(Value::Null);
            json(StatusCode::OK, v)
        }
        (["library", title], Method::GET) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let title = title.to_lowercase();
            if !valid_title(&title) {
                return jerr(StatusCode::BAD_REQUEST, "invalid title");
            }
            let tzo = qi(&req, "tzo").unwrap_or(0);
            let st2 = st.clone();
            let v = tokio::task::spawn_blocking(move || library_detail(&st2, &t, &title, tzo)).await.unwrap_or(Value::Null);
            json(StatusCode::OK, v)
        }
        (["library", title, "hidden"], Method::PUT) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let title = title.to_lowercase();
            if !valid_title(&title) {
                return jerr(StatusCode::BAD_REQUEST, "invalid title");
            }
            #[derive(Deserialize)]
            struct B {
                hidden: bool,
            }
            let b: B = match body(req, 4096).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            match t.play.set_hidden(&title, b.hidden) {
                Ok(()) => json(StatusCode::OK, json!({"ok":true,"hidden":b.hidden})),
                Err(e) => io_err(e),
            }
        }
        (["library", title, "name"], Method::PUT) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let title = title.to_lowercase();
            if !valid_title(&title) {
                return jerr(StatusCode::BAD_REQUEST, "invalid title");
            }
            #[derive(Deserialize)]
            struct B {
                #[serde(default)]
                name: String,
            }
            let b: B = match body(req, 4096).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            match t.play.set_name(&title, &b.name) {
                Ok(()) => {
                    let mut info = st.library.info(&title, &t.store.title_name(&title));
                    apply_custom_name(&mut info, t.play.names().get(&title));
                    json(StatusCode::OK, json!({"ok":true,"name":info["name"],"custom_name":info["custom_name"],"default_name":info["default_name"]}))
                }
                Err(e) => io_err(e),
            }
        }
        (["playtime", "sessions"], Method::POST) => {
            if is_web(&req) {
                manual_session(t, req).await
            } else {
                post_sessions(st, t, req).await
            }
        }
        (["playtime", "sessions"], Method::GET) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let title = q(&req, "title").map(|s| s.to_lowercase());
            let member = q(&req, "member");
            let limit = qi(&req, "limit").unwrap_or(100).clamp(1, 2000) as usize;
            let labels = Labels::new(&st, &t);
            let mut v: Vec<Session> = t.play.sessions().into_iter().filter(|s| title.as_ref().is_none_or(|x| &s.title == x) && member.as_ref().is_none_or(|m| *m == mkey(&s.device, &s.uid))).collect();
            v.sort_by_key(|s| std::cmp::Reverse(s.start));
            v.truncate(limit);
            let out: Vec<Value> = v.iter().map(|s| labels.session(s)).collect();
            json(StatusCode::OK, json!({"sessions": out}))
        }
        (["playtime", "sessions"], Method::DELETE) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            #[derive(Deserialize)]
            struct B {
                device: String,
                uid: String,
                title: String,
                start: i64,
            }
            let b: B = match body(req, 4096).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            match t.play.delete_session(&b.device, &b.uid, &b.title.to_lowercase(), b.start) {
                Ok(true) => {
                    t.store.log("play_delete", &b.device, "", &b.title, None, &b.start.to_string());
                    json(StatusCode::OK, json!({"ok":true}))
                }
                Ok(false) => jerr(StatusCode::NOT_FOUND, "session not found"),
                Err(e) => io_err(e),
            }
        }
        (["playtime", "totals"], Method::POST) => {
            let Some(device) = device_of(&req) else { return jerr(StatusCode::BAD_REQUEST, "X-Device required") };
            #[derive(Deserialize)]
            struct B {
                totals: Vec<Total2>,
            }
            #[derive(Deserialize)]
            struct Total2 {
                uid: String,
                title: String,
                playtime_s: i64,
                #[serde(default)]
                launches: i64,
                #[serde(default)]
                first: i64,
                #[serde(default)]
                last: i64,
                /// the console's NACP name (newer sysmodules)
                #[serde(default)]
                name: String,
            }
            let b: B = match body(req, 1 << 20).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let titles: Vec<String> = b.totals.iter().map(|x| x.title.to_lowercase()).collect();
            let mut named = BTreeSet::new();
            for x in &b.totals {
                let title = x.title.to_lowercase();
                let n = x.name.trim();
                if !n.is_empty() && valid_title(&title) && named.insert(title.clone()) {
                    st.library.console_report(&title, Some(n), None, None);
                }
            }
            let list: Vec<Total> = b
                .totals
                .into_iter()
                .take(5000)
                .map(|x| Total { device: device.clone(), uid: x.uid.to_lowercase(), title: x.title.to_lowercase(), playtime_s: x.playtime_s, launches: x.launches, first: x.first, last: x.last, at: 0 })
                .collect();
            match t.play.set_totals(&device, list, st.now()) {
                Ok(n) => {
                    note_titles(&st, &titles);
                    json(StatusCode::OK, json!({"ok":true,"accepted":n}))
                }
                Err(e) => io_err(e),
            }
        }
        (["playtime", "stats"], Method::GET) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let p = StatsParams::from(&req, st.now());
            let st2 = st.clone();
            let v = tokio::task::spawn_blocking(move || stats(&st2, &t, &p)).await.unwrap_or(Value::Null);
            json(StatusCode::OK, v)
        }
        (["collections"], Method::GET) => json(StatusCode::OK, json!({"collections": t.play.collections(), "hidden": t.play.hidden()})),
        (["collections"], Method::POST) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            #[derive(Deserialize)]
            struct B {
                name: String,
                #[serde(default)]
                titles: Vec<String>,
            }
            let b: B = match body(req, 1 << 18).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let name = clean_name(&b.name);
            if name.is_empty() {
                return jerr(StatusCode::BAD_REQUEST, "name required");
            }
            if t.play.collections().len() >= 200 {
                return jerr(StatusCode::BAD_REQUEST, "too many collections");
            }
            match t.play.create_collection(&name, b.titles) {
                Ok(c) => json(StatusCode::OK, serde_json::to_value(c).unwrap()),
                Err(e) => io_err(e),
            }
        }
        (["collections", id], Method::PUT) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            let id = id.to_string();
            #[derive(Deserialize)]
            struct B {
                name: Option<String>,
                titles: Option<Vec<String>>,
            }
            let b: B = match body(req, 1 << 18).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let name = b.name.map(|n| clean_name(&n)).filter(|n| !n.is_empty());
            match t.play.update_collection(&id, name, b.titles) {
                Ok(Some(c)) => json(StatusCode::OK, serde_json::to_value(c).unwrap()),
                Ok(None) => jerr(StatusCode::NOT_FOUND, "collection not found"),
                Err(e) => io_err(e),
            }
        }
        (["collections", id], Method::DELETE) => {
            if let Err(r) = need_web(&req) {
                return r;
            }
            match t.play.delete_collection(id) {
                Ok(true) => json(StatusCode::OK, json!({"ok":true})),
                Ok(false) => jerr(StatusCode::NOT_FOUND, "collection not found"),
                Err(e) => io_err(e),
            }
        }
        _ => jerr(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    }
}

fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(40).collect()
}

/// `PUT /titles/{t}`: console reports (name, publisher, version) go to the library too;
/// the tenant's own name/aliases are handled by the §3 handler.
async fn put_title(st: Arc<AppState>, t: Arc<Tenant>, req: Request, title: &str) -> Response {
    let (parts, b) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(b, 1 << 16).await else { return jerr(StatusCode::BAD_REQUEST, "bad body") };
    let web = parts.extensions.get::<crate::app::Auth>().is_some_and(|a| a.is_web());
    if !web && valid_title(title) {
        if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
            st.library.console_report(title, s("name").as_deref(), s("publisher").as_deref(), s("version").as_deref());
            note_titles(&st, &[title.to_string()]);
        }
    }
    let rest = format!("/titles/{title}");
    crate::api::handle(t, Request::from_parts(parts, Body::from(bytes)), &rest).await
}

async fn post_sessions(st: Arc<AppState>, t: Arc<Tenant>, req: Request) -> Response {
    let Some(device) = device_of(&req) else { return jerr(StatusCode::BAD_REQUEST, "X-Device required") };
    #[derive(Deserialize)]
    struct S {
        uid: String,
        title: String,
        start: i64,
        end: i64,
        secs: i64,
    }
    #[derive(Deserialize)]
    struct B {
        sessions: Vec<S>,
    }
    let b: B = match body(req, 1 << 20).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.sessions.len() > 500 {
        return jerr(StatusCode::BAD_REQUEST, "at most 500 sessions per call");
    }
    let list: Vec<Session> = b
        .sessions
        .into_iter()
        .map(|s| Session { device: device.clone(), uid: s.uid.to_lowercase(), title: s.title.to_lowercase(), start: s.start, end: s.end, secs: s.secs, src: "console".into(), deleted: false })
        .collect();
    let titles: Vec<String> = list.iter().map(|s| s.title.clone()).collect();
    match t.play.add_sessions(list, st.now()) {
        Ok(v) => {
            let acc = v.iter().filter(|x| **x == Verdict::Accepted).count();
            let dup = v.iter().filter(|x| **x == Verdict::Duplicate).count();
            let rej: Vec<Value> = v.iter().enumerate().filter_map(|(i, x)| if let Verdict::Rejected(e) = x { Some(json!({"index":i,"error":e})) } else { None }).collect();
            if acc > 0 {
                note_titles(&st, &titles);
            }
            json(StatusCode::OK, json!({"accepted":acc,"duplicate":dup,"rejected":rej}))
        }
        Err(e) => io_err(e),
    }
}

async fn manual_session(t: Arc<Tenant>, req: Request) -> Response {
    #[derive(Deserialize)]
    struct B {
        #[serde(default)]
        member: String,
        title: String,
        start: i64,
        secs: i64,
    }
    let b: B = match body(req, 4096).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (device, uid) = match b.member.split_once('|') {
        Some((d, u)) if valid_uid(u) => (d.to_string(), u.to_string()),
        _ if b.member.is_empty() => ("web".to_string(), "0".repeat(32)),
        _ => return jerr(StatusCode::BAD_REQUEST, "member must be <device>|<uid>"),
    };
    let s = Session { device, uid, title: b.title.to_lowercase(), start: b.start, end: b.start + b.secs, secs: b.secs, src: "manual".into(), deleted: false };
    match t.play.add_sessions(vec![s.clone()], t.store.now()) {
        Ok(v) => match &v[0] {
            Verdict::Accepted => {
                t.store.log("play_add", &s.device, "", &s.title, None, &format!("{} s", s.secs));
                json(StatusCode::OK, json!({"ok":true}))
            }
            Verdict::Duplicate => jerr(StatusCode::CONFLICT, "a session with that start already exists"),
            Verdict::Rejected(e) => jerr(StatusCode::BAD_REQUEST, e),
        },
        Err(e) => io_err(e),
    }
}

// ---------------- aggregation helpers ----------------

fn mkey(device: &str, uid: &str) -> String {
    format!("{device}|{uid}")
}

/// Puts the user's own name (if any) over the library name; keeps the library name
/// as `default_name` so the UI can show it and offer a reset.
fn apply_custom_name(info: &mut Value, custom: Option<&String>) {
    if !info.is_object() {
        return;
    }
    if info.get("default_name").is_none() {
        info["default_name"] = info["name"].clone();
    }
    match custom {
        Some(n) => {
            info["name"] = n.clone().into();
            info["custom_name"] = n.clone().into();
        }
        None => info["custom_name"] = "".into(),
    }
}

/// Names for members, groups and titles of one tenant.
struct Labels {
    /// member key -> (nickname, group id)
    members: HashMap<String, (String, String)>,
    groups: HashMap<String, String>,
    names: HashMap<String, Value>,
}

impl Labels {
    fn new(st: &AppState, t: &Tenant) -> Labels {
        let (groups, map) = t.store.profiles();
        let members = map.iter().map(|m| (mkey(&m.device, &m.uid), (m.nickname.clone(), m.profile.clone()))).collect();
        let groups = groups.into_iter().map(|g| (g.id, g.name)).collect();
        let mut titles: BTreeSet<String> = t.play.titles();
        for h in t.store.list_heads(None) {
            titles.insert(h.title);
        }
        let pairs: Vec<(String, String)> = titles.into_iter().map(|x| {
            let n = t.store.title_name(&x);
            (x, n)
        }).collect();
        let mut names = st.library.infos(&pairs);
        for (title, n) in t.play.names() {
            if let Some(v) = names.get_mut(&title) {
                apply_custom_name(v, Some(&n));
            }
        }
        Labels { members, groups, names }
    }
    fn name(&self, title: &str) -> String {
        self.names.get(title).and_then(|v| v["name"].as_str()).map(String::from).unwrap_or_else(|| title.to_uppercase())
    }
    fn group_of(&self, device: &str, uid: &str) -> String {
        self.members.get(&mkey(device, uid)).map(|m| m.1.clone()).unwrap_or_default()
    }
    fn member_label(&self, device: &str, uid: &str) -> String {
        match self.members.get(&mkey(device, uid)) {
            Some((n, _)) if !n.is_empty() => format!("{device} · {n}"),
            _ if device == "web" => "手动记录".into(),
            _ => format!("{device} · {}", &uid[..8.min(uid.len())]),
        }
    }
    fn group_label(&self, g: &str) -> String {
        if g.is_empty() { "未分组".into() } else { self.groups.get(g).cloned().unwrap_or_else(|| g.to_string()) }
    }
    fn session(&self, s: &Session) -> Value {
        json!({
            "device": s.device, "uid": s.uid, "title": s.title, "name": self.name(&s.title), "start": s.start, "end": s.end, "secs": s.secs, "src": s.src,
            "member": mkey(&s.device, &s.uid), "member_label": self.member_label(&s.device, &s.uid), "group": self.group_of(&s.device, &s.uid),
        })
    }
}

fn library_list(st: &AppState, t: &Tenant, _tzo: i64) -> Value {
    let now = st.now();
    let labels = Labels::new(st, t);
    let sessions = t.play.sessions();
    let totals = t.play.totals();
    let heads = t.store.list_heads(None);
    let colls = t.play.collections();
    let hidden = t.play.hidden();
    let per = member_title_secs(&sessions, &totals);
    let mut titles: BTreeSet<String> = sessions.iter().map(|s| s.title.clone()).collect();
    titles.extend(totals.iter().map(|x| x.title.clone()));
    titles.extend(heads.iter().map(|h| h.title.clone()));
    let mut games = vec![];
    for title in &titles {
        let info = labels.names.get(title).cloned().unwrap_or(Value::Null);
        let mut secs = 0i64;
        let mut members: BTreeSet<String> = BTreeSet::new();
        let mut devices: BTreeSet<String> = BTreeSet::new();
        let mut groups: BTreeSet<String> = BTreeSet::new();
        for ((d, u, tt), (ss, sys)) in per.range((String::new(), String::new(), String::new())..) {
            if tt != title {
                continue;
            }
            secs += (*ss).max(*sys);
            members.insert(mkey(d, u));
            devices.insert(d.clone());
            groups.insert(labels.group_of(d, u));
        }
        let ts: Vec<&Session> = sessions.iter().filter(|s| &s.title == title).collect();
        let tt: Vec<&Total> = totals.iter().filter(|x| &x.title == title).collect();
        let launches: i64 = tt.iter().map(|x| x.launches).sum::<i64>().max(ts.len() as i64);
        let first = ts.iter().map(|s| s.start).chain(tt.iter().map(|x| x.first).filter(|v| *v > 0)).min().unwrap_or(0);
        let last = ts.iter().map(|s| s.end).chain(tt.iter().map(|x| x.last).filter(|v| *v > 0)).max().unwrap_or(0);
        let secs_2w: i64 = ts.iter().filter(|s| s.end >= now - 14 * 86400).map(|s| s.secs).sum();
        let hs: Vec<_> = heads.iter().filter(|h| &h.title == title).collect();
        for h in &hs {
            groups.insert(h.profile.clone());
        }
        groups.remove("");
        let saves = if hs.is_empty() {
            Value::Null
        } else {
            json!({"groups": hs.iter().map(|h| h.profile.clone()).collect::<Vec<_>>(), "size": hs.iter().map(|h| h.size).sum::<u64>(), "last_saved": hs.iter().map(|h| h.saved_at).max().unwrap_or(0), "revisions": hs.iter().map(|h| h.revisions).sum::<usize>()})
        };
        games.push(json!({
            "title": title, "name": info["name"], "publisher": info["publisher"], "release": info["release"], "icon": info["icon"], "banner": info["banner"],
            "category": info["category"],
            "secs": secs, "sessions": ts.len(), "launches": launches, "first_played": first, "last_played": last, "secs_2w": secs_2w,
            "groups": groups, "members": members, "devices": devices, "saves": saves,
            "collections": colls.iter().filter(|c| c.titles.contains(title)).map(|c| c.id.clone()).collect::<Vec<_>>(),
            "hidden": hidden.contains(title),
        }));
    }
    let (gs, map) = t.store.profiles();
    let members: Vec<Value> = map.iter().map(|m| json!({"key": mkey(&m.device, &m.uid), "device": m.device, "uid": m.uid, "nickname": m.nickname, "group": m.profile, "label": labels.member_label(&m.device, &m.uid)})).collect();
    let mut devs: BTreeSet<String> = map.iter().map(|m| m.device.clone()).collect();
    devs.extend(sessions.iter().map(|s| s.device.clone()));
    json!({
        "games": games,
        "groups": gs.iter().map(|g| json!({"id": g.id, "name": g.name})).collect::<Vec<_>>(),
        "members": members,
        "devices": devs,
        "collections": colls,
        "now": now,
    })
}

fn library_detail(st: &AppState, t: &Tenant, title: &str, tzo: i64) -> Value {
    let now = st.now();
    let tz = Tz::from_tzo(tzo);
    let labels = Labels::new(st, t);
    let mut info = st.library.info(title, &t.store.title_name(title));
    apply_custom_name(&mut info, t.play.names().get(title));
    let sessions: Vec<Session> = t.play.sessions().into_iter().filter(|s| s.title == title).collect();
    let totals: Vec<Total> = t.play.totals().into_iter().filter(|x| x.title == title).collect();
    let per = member_title_secs(&sessions, &totals);
    let mut per_member = vec![];
    let mut total = 0i64;
    for ((d, u, _), (ss, sys)) in &per {
        let ms: Vec<&Session> = sessions.iter().filter(|s| &s.device == d && &s.uid == u).collect();
        let tt = totals.iter().find(|x| &x.device == d && &x.uid == u);
        total += (*ss).max(*sys);
        let g = labels.group_of(d, u);
        per_member.push(json!({
            "member": mkey(d, u), "device": d, "uid": u, "label": labels.member_label(d, u), "group": g, "group_name": labels.group_label(&g),
            "secs": (*ss).max(*sys), "session_secs": ss, "system_secs": sys, "sessions": ms.len(),
            "launches": tt.map(|x| x.launches).unwrap_or(0).max(ms.len() as i64),
            "first": ms.iter().map(|s| s.start).chain(tt.map(|x| x.first).filter(|v| *v > 0)).min().unwrap_or(0),
            "last": ms.iter().map(|s| s.end).chain(tt.map(|x| x.last).filter(|v| *v > 0)).max().unwrap_or(0),
        }));
    }
    per_member.sort_by_key(|v| std::cmp::Reverse(v["secs"].as_i64().unwrap_or(0)));
    // daily seconds, last 90 days
    let from = tz.day_start(now) - 89 * 86400;
    let mut daily: BTreeMap<String, f64> = BTreeMap::new();
    for i in 0..90 {
        daily.insert(tz.date_key(from + i * 86400 + 43200), 0.0);
    }
    for s in &sessions {
        if s.end < from {
            continue;
        }
        for (pt, secs) in split_span(s.start, s.end, s.secs, &|x| tz.next_day(x)) {
            if pt >= from {
                *daily.entry(tz.date_key(pt)).or_default() += secs;
            }
        }
    }
    let mut recent: Vec<&Session> = sessions.iter().collect();
    recent.sort_by_key(|s| std::cmp::Reverse(s.start));
    let heads: Vec<Value> = t
        .store
        .list_heads(None)
        .into_iter()
        .filter(|h| h.title == title)
        .map(|h| json!({"group": h.profile, "group_name": h.profile_name, "rev": h.rev, "saved_at": h.saved_at, "size": h.size, "device": h.device, "revisions": h.revisions}))
        .collect();
    info["secs"] = total.into();
    info["secs_2w"] = sessions.iter().filter(|s| s.end >= now - 14 * 86400).map(|s| s.secs).sum::<i64>().into();
    info["sessions"] = sessions.len().into();
    info["first_played"] = per_member.iter().filter_map(|v| v["first"].as_i64()).filter(|v| *v > 0).min().unwrap_or(0).into();
    info["last_played"] = per_member.iter().filter_map(|v| v["last"].as_i64()).max().unwrap_or(0).into();
    info["per_member"] = Value::Array(per_member);
    info["recent_sessions"] = recent.iter().take(50).map(|s| labels.session(s)).collect::<Vec<_>>().into();
    info["daily"] = daily.into_iter().map(|(k, v)| json!({"date": k, "secs": v.round() as i64})).collect::<Vec<_>>().into();
    info["saves"] = Value::Array(heads);
    info["collections"] = t.play.collections().iter().filter(|c| c.titles.iter().any(|x| x == title)).map(|c| c.id.clone()).collect::<Vec<_>>().into();
    info["hidden"] = t.play.hidden().contains(title).into();
    info
}

pub struct StatsParams {
    from: i64,
    to: i64,
    bucket: String,
    split: String,
    group: Option<String>,
    device: Option<String>,
    member: Option<String>,
    title: Option<String>,
    collection: Option<String>,
    tzo: i64,
    all: bool,
}

impl StatsParams {
    fn from(req: &Request, now: i64) -> StatsParams {
        let to = qi(req, "to").unwrap_or(now).min(now + 86400);
        let all = q(req, "from").as_deref() == Some("all");
        let from = if all { 0 } else { qi(req, "from").unwrap_or(to - 30 * 86400) };
        let bucket = match q(req, "bucket").as_deref() {
            Some("week") => "week",
            Some("month") => "month",
            _ => "day",
        };
        let split = match q(req, "split").as_deref() {
            Some("group") => "group",
            Some("device") => "device",
            Some("member") => "member",
            Some("none") => "none",
            _ => "title",
        };
        let f = |k: &str| q(req, k).filter(|s| !s.is_empty());
        StatsParams {
            from,
            to,
            bucket: bucket.into(),
            split: split.into(),
            group: f("group"),
            device: f("device"),
            member: f("member"),
            title: f("title").map(|s| s.to_lowercase()),
            collection: f("collection"),
            tzo: qi(req, "tzo").unwrap_or(0),
            all,
        }
    }
}

fn stats(st: &AppState, t: &Tenant, p: &StatsParams) -> Value {
    let tz = Tz::from_tzo(p.tzo);
    let labels = Labels::new(st, t);
    let coll_titles: Option<BTreeSet<String>> = p.collection.as_ref().map(|id| t.play.collections().into_iter().find(|c| &c.id == id).map(|c| c.titles.into_iter().collect()).unwrap_or_default());
    let sessions: Vec<Session> = t
        .play
        .sessions()
        .into_iter()
        .filter(|s| p.title.as_ref().is_none_or(|x| &s.title == x))
        .filter(|s| coll_titles.as_ref().is_none_or(|c| c.contains(&s.title)))
        .filter(|s| p.device.as_ref().is_none_or(|d| &s.device == d))
        .filter(|s| p.member.as_ref().is_none_or(|m| *m == mkey(&s.device, &s.uid)))
        .filter(|s| p.group.as_ref().is_none_or(|g| *g == labels.group_of(&s.device, &s.uid)))
        .collect();
    let mut from = p.from;
    if p.all {
        from = sessions.iter().map(|s| s.start).min().unwrap_or(p.to - 30 * 86400);
    }
    let from = tz.bucket_start(from, &p.bucket);
    let to = p.to;
    let key_of = |s: &Session| -> String {
        match p.split.as_str() {
            "group" => labels.group_of(&s.device, &s.uid),
            "device" => s.device.clone(),
            "member" => mkey(&s.device, &s.uid),
            "none" => "all".into(),
            _ => s.title.clone(),
        }
    };
    let label_of = |k: &str| -> String {
        match p.split.as_str() {
            "group" => labels.group_label(k),
            "device" => k.to_string(),
            "member" => {
                let (d, u) = k.split_once('|').unwrap_or((k, ""));
                labels.member_label(d, u)
            }
            "none" => "全部".into(),
            _ => labels.name(k),
        }
    };
    // bucket starts
    let mut buckets: Vec<i64> = vec![];
    let mut b = from;
    while b < to && buckets.len() < 4000 {
        buckets.push(b);
        b = tz.next_bucket(b, &p.bucket);
    }
    let mut parts: BTreeMap<i64, HashMap<String, f64>> = BTreeMap::new();
    let mut keys: HashMap<String, f64> = HashMap::new();
    let mut by_hour = [0f64; 24];
    let mut by_week = [0f64; 7];
    let mut heat: BTreeMap<String, f64> = BTreeMap::new();
    let mut nsess = 0;
    let mut games: BTreeSet<String> = BTreeSet::new();
    for s in &sessions {
        if s.end <= from || s.start >= to {
            continue;
        }
        let mut counted = false;
        let k = key_of(s);
        for (pt, secs) in split_span(s.start, s.end.max(s.start + 1), s.secs, &|x| tz.next_hour(x)) {
            if pt < from || pt >= to || secs <= 0.0 {
                continue;
            }
            counted = true;
            *parts.entry(tz.bucket_start(pt, &p.bucket)).or_default().entry(k.clone()).or_default() += secs;
            *keys.entry(k.clone()).or_default() += secs;
            by_hour[tz.hour(pt)] += secs;
            by_week[tz.weekday(pt)] += secs;
            *heat.entry(tz.date_key(pt)).or_default() += secs;
        }
        if counted {
            nsess += 1;
            games.insert(s.title.clone());
        }
    }
    let mut ks: Vec<(String, f64)> = keys.into_iter().collect();
    ks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    let top: BTreeSet<String> = ks.iter().take(8).map(|(k, _)| k.clone()).collect();
    let mut key_list: Vec<Value> = ks.iter().take(8).map(|(k, v)| json!({"key": k, "label": label_of(k), "secs": v.round() as i64})).collect();
    let other: f64 = ks.iter().skip(8).map(|(_, v)| v).sum();
    if other > 0.0 {
        key_list.push(json!({"key": "_other", "label": "其他", "secs": other.round() as i64}));
    }
    let total: f64 = ks.iter().map(|(_, v)| v).sum();
    let bucket_list: Vec<Value> = buckets
        .iter()
        .map(|b| {
            let mut pm: BTreeMap<String, i64> = BTreeMap::new();
            let mut sum = 0f64;
            if let Some(m) = parts.get(b) {
                for (k, v) in m {
                    sum += v;
                    let kk = if top.contains(k) { k.clone() } else { "_other".into() };
                    *pm.entry(kk).or_default() += v.round() as i64;
                }
            }
            json!({"start": b, "label": tz.local(*b).format(if p.bucket == "month" { "%Y-%m" } else { "%m-%d" }).to_string(), "secs": sum.round() as i64, "parts": pm})
        })
        .collect();
    let days = heat.values().filter(|v| **v >= 1.0).count();
    let span_days = ((to - from) as f64 / 86400.0).ceil().max(1.0);
    json!({
        "from": from, "to": to, "bucket": p.bucket, "split": p.split,
        "buckets": bucket_list, "keys": key_list,
        "totals": {"secs": total.round() as i64, "sessions": nsess, "games": games.len(), "days": days, "avg_per_day": (total / span_days).round() as i64},
        "by_hour": by_hour.iter().map(|v| v.round() as i64).collect::<Vec<_>>(),
        "by_weekday": by_week.iter().map(|v| v.round() as i64).collect::<Vec<_>>(),
        "heatmap": heat.into_iter().map(|(k, v)| (k, json!(v.round() as i64))).collect::<serde_json::Map<String, Value>>(),
    })
}
