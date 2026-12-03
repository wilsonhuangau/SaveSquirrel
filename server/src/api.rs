//! `/api/v2` handlers.

use crate::tenant::Tenant;
use crate::app::{UploadError, auth_parts, jerr, json, stream_to_tmp};
use crate::archive::{ArchiveError, inspect_zip};
use crate::store::{Commit, CommitReq, StoreError, VERSION, is_hex, valid_slug, valid_title, valid_uid};
use std::io::Read;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::io::ReaderStream;

type St = Arc<Tenant>;

fn store_err(e: StoreError) -> Response {
    match e {
        StoreError::NotFound(w) => jerr(StatusCode::NOT_FOUND, &format!("{w} not found")),
        StoreError::Bad(m) => jerr(StatusCode::BAD_REQUEST, &m),
        StoreError::Conflict(h) => json(
            StatusCode::CONFLICT,
            json!({"error":"conflict","rev":h.rev,"device":h.device,"saved_at":h.saved_at,"content":h.content}),
        ),
        StoreError::Locked(l) => json(StatusCode::LOCKED, json!({"error":"locked","device":l.device,"expires":l.expires})),
        StoreError::Busy(m) => jerr(StatusCode::CONFLICT, &m),
        StoreError::HeadRev => jerr(StatusCode::BAD_REQUEST, "cannot delete head revision"),
        StoreError::Io(m) => {
            tracing::error!("internal: {m}");
            jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

fn hdr<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    // Header values are bytes; accept UTF-8 (to_str() is ASCII-only, which rejected
    // device names like "w的Switch" that consoles send as raw UTF-8).
    h.get(k).and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
}

fn device_of(h: &HeaderMap) -> Option<String> {
    let d = hdr(h, "x-device")?.trim();
    if d.is_empty() || d.chars().count() > 64 || d.chars().any(|c| c.is_control()) { None } else { Some(d.to_string()) }
}

fn query(req: &Request, key: &str) -> Option<String> {
    req.uri().query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| percent_encoding::percent_decode_str(v).decode_utf8_lossy().to_string())
    })
}

fn bad(msg: &str) -> Response {
    jerr(StatusCode::BAD_REQUEST, msg)
}

fn check_ids(profile: &str, title: &str) -> Result<(), Response> {
    if !valid_slug(profile) {
        return Err(bad("invalid profile (want [a-z0-9_-]{1,32})"));
    }
    if !valid_title(title) {
        return Err(bad("invalid title (want 16 lowercase hex digits)"));
    }
    Ok(())
}

async fn read_json<T: for<'de> Deserialize<'de>>(body: Body) -> Result<T, Response> {
    let b = axum::body::to_bytes(body, 1 << 20).await.map_err(|_| bad("body too large or unreadable"))?;
    serde_json::from_slice(&b).map_err(|e| bad(&format!("invalid JSON: {e}")))
}

fn clean_text(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(max).collect()
}

pub async fn handle(st: St, req: Request, rest: &str) -> Response {
    let segs: Vec<&str> = rest.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    let method = req.method().clone();
    let m405 = || jerr(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    match segs.as_slice() {
        ["ping"] => match method {
            Method::GET | Method::HEAD => json(StatusCode::OK, json!({"ok":true,"version":VERSION,"time":st.store.now()})),
            _ => m405(),
        },
        ["devices", "register"] if method == Method::POST => register(st, req).await,
        ["profiles"] if method == Method::GET => {
            let (profiles, map) = st.store.profiles();
            json(StatusCode::OK, json!({"profiles":profiles,"map":map}))
        }
        ["profiles", "map"] if method == Method::PUT => map_user(st, req).await,
        ["profiles", id] if method == Method::PUT => rename_profile(st, req, id).await,
        ["groups"] if method == Method::GET => {
            let ls = |d: &str| st.pairing.list().iter().find(|x| x.device == d).map(|x| x.last_seen).unwrap_or(0);
            json(StatusCode::OK, serde_json::Value::Array(st.store.groups(&ls)))
        }
        ["groups"] if method == Method::POST => create_group(st, req).await,
        ["groups", id] if method == Method::PUT => rename_profile(st, req, id).await,
        ["groups", id] if method == Method::DELETE => delete_group(st, req, id).await,
        ["members"] if method == Method::DELETE => delete_member(st, req).await,
        ["saves"] if method == Method::GET => {
            let p = query(&req, "profile");
            if p.as_deref().is_some_and(|p| !valid_slug(p)) {
                return bad("invalid profile");
            }
            let names = st.play.names();
            let mut heads = st.store.list_heads(p.as_deref());
            for h in &mut heads {
                if let Some(n) = names.get(&h.title) {
                    h.title_name = n.clone();
                }
            }
            json(StatusCode::OK, serde_json::to_value(heads).unwrap())
        }
        ["activity"] if method == Method::GET => {
            let limit = query(&req, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(50).clamp(1, 500);
            json(StatusCode::OK, serde_json::to_value(st.store.activity.recent(limit)).unwrap())
        }
        ["stats"] if method == Method::GET => stats(st),
        ["nx2apple"] if method == Method::GET => nx2apple_get(&st),
        ["nx2apple"] if method == Method::PUT => nx2apple_put(st, req).await,
        ["saves", p, t] if method == Method::GET => get_save(st, p, t),
        ["saves", p, t] if method == Method::DELETE => delete_game(st, req, p, t).await,
        ["saves", p, t, "data"] => match method {
            Method::GET | Method::HEAD => get_data(st, req, p, t).await,
            Method::PUT => put_data(st, req, p, t).await,
            _ => m405(),
        },
        ["saves", p, t, "lease"] => lease(st, req, p, t),
        ["saves", p, t, "rollback"] if method == Method::POST => rollback(st, req, p, t).await,
        ["saves", p, t, "upload"] if method == Method::PUT => upload(st, req, p, t).await,
        ["saves", p, t, "copy"] if method == Method::POST => copy(st, req, p, t).await,
        ["saves", p, t, "diff"] if method == Method::GET => diff(st, req, p, t).await,
        ["saves", p, t, "revs", n] if method == Method::DELETE => delete_rev(st, req, p, t, n).await,
        ["saves", p, t, "revs", n] if method == Method::PUT => edit_rev(st, req, p, t, n).await,
        ["titles", t] if method == Method::PUT => put_title(st, req, t).await,
        ["devices", ..] | ["members"] | ["profiles", ..] | ["groups", ..] | ["saves", ..] | ["titles", ..] | ["activity"] | ["stats"] | ["nx2apple"] => m405(),
        _ => jerr(StatusCode::NOT_FOUND, "no such endpoint"),
    }
}

// ---------------- identity ----------------

#[derive(Deserialize)]
struct RegUser {
    uid: String,
    #[serde(default)]
    nickname: String,
}
#[derive(Deserialize)]
struct RegBody {
    #[serde(default)]
    device: String,
    users: Vec<RegUser>,
}

async fn register(st: St, req: Request) -> Response {
    let dev_hdr = device_of(req.headers());
    let body: RegBody = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let device = clean_text(&body.device, 64);
    let device = if device.is_empty() { dev_hdr.unwrap_or_default() } else { device };
    if device.is_empty() {
        return bad("device required");
    }
    if body.users.len() > 64 {
        return bad("too many users");
    }
    let mut map = vec![];
    let pending = st.pairing.pending_group(&device);
    for u in &body.users {
        let uid = u.uid.to_lowercase();
        if !valid_uid(&uid) {
            return bad("invalid uid (want 32 hex digits)");
        }
        match st.store.register_user(&device, &uid, &clean_text(&u.nickname, 64), pending.as_deref()) {
            Ok(p) => map.push(json!({"uid":uid,"profile":p.id,"name":p.name})),
            Err(e) => return store_err(e),
        }
    }
    if pending.is_some() {
        st.pairing.set_pending_group(&device, None);
    }
    json(StatusCode::OK, json!({ "map": map }))
}

async fn create_group(st: St, req: Request) -> Response {
    #[derive(Deserialize)]
    struct B {
        name: String,
    }
    let b: B = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = clean_text(&b.name, 64);
    if name.is_empty() {
        return bad("name required");
    }
    match st.store.create_group(&name) {
        Ok(p) => {
            st.store.log("group_create", "web", &p.id, "", None, &p.name);
            json(StatusCode::OK, json!({"ok":true,"id":p.id,"name":p.name}))
        }
        Err(e) => store_err(e),
    }
}

#[derive(Deserialize)]
struct MapBody {
    device: String,
    uid: String,
    profile: String,
    #[serde(default = "yes")]
    carry: bool,
}
fn yes() -> bool {
    true
}

async fn map_user(st: St, req: Request) -> Response {
    let b: MapBody = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (device, uid, profile) = (clean_text(&b.device, 64), b.uid.to_lowercase(), clean_text(&b.profile, 64));
    if device.is_empty() || profile.is_empty() {
        return bad("device and profile required");
    }
    if !valid_uid(&uid) {
        return bad("invalid uid (want 32 hex digits)");
    }
    let carry = b.carry;
    let st_log = st.clone();
    let dev_log = device.clone();
    match tokio::task::spawn_blocking(move || st.store.map_user(&device, &uid, &profile, carry).map(|r| (r, uid))).await {
        Ok(Ok(((p, carried), uid))) => {
            st_log.store.log("member_move", &dev_log, &p.id, "", None, &format!("{} \u{2192} {} (carried {carried})", &uid[..8], p.name));
            json(StatusCode::OK, json!({"ok":true,"uid":uid,"profile":p.id,"name":p.name,"carried":carried}))
        }
        Ok(Err(e)) => store_err(e),
        Err(_) => jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn rename_profile(st: St, req: Request, id: &str) -> Response {
    if !valid_slug(id) {
        return bad("invalid profile");
    }
    #[derive(Deserialize)]
    struct B {
        name: String,
    }
    let b: B = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = clean_text(&b.name, 64);
    if name.is_empty() {
        return bad("name required");
    }
    match st.store.rename_profile(id, &name) {
        Ok(p) => {
            st.store.log("group_rename", "web", &p.id, "", None, &p.name);
            json(StatusCode::OK, json!({"ok":true,"id":p.id,"name":p.name}))
        }
        Err(e) => store_err(e),
    }
}

// ---------------- saves ----------------

fn get_save(st: St, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let ix = match st.store.read_index(p, t) {
        Ok(Some(ix)) => ix,
        Ok(None) => return jerr(StatusCode::NOT_FOUND, "save not found"),
        Err(e) => return store_err(e),
    };
    let meta = json!({"profile":ix.profile,"title":ix.title,"rev":ix.rev,"next_rev":ix.next_rev,"history":ix.history});
    let mut v = json!({
        "profile": ix.profile,
        "profile_name": st.store.profile(&ix.profile).map(|p| p.name).unwrap_or_default(),
        "title": ix.title,
        "title_name": st.play.names().get(&ix.title).cloned().unwrap_or_else(|| st.store.title_name(&ix.title)),
        "rev": ix.rev,
        "next_rev": ix.next_rev,
        "history": ix.history,
        "meta": meta,
    });
    if let Some(l) = st.store.lease(p, t) {
        v["lease"] = json!(l);
    }
    json(StatusCode::OK, v)
}

async fn get_data(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let rev = match query(&req, "rev") {
        None => None,
        Some(s) => match s.parse::<u64>() {
            Ok(n) if n > 0 => Some(n),
            _ => return bad("invalid rev"),
        },
    };
    if rev.is_none() && query(&req, "force").as_deref() != Some("1") {
        let dev = device_of(req.headers()).unwrap_or_default();
        if let Some(l) = st.store.held_by_other(p, t, &dev) {
            return store_err(StoreError::Locked(l));
        }
    }
    let (file, r) = match st.store.open_rev(p, t, rev) {
        Ok(x) => x,
        Err(e) => return store_err(e),
    };
    let (file, r, dmsync) = match query(&req, "format").as_deref() {
        None | Some("zip") => (file, r, false),
        Some("dmsync") => match revision_as_dmsync(&st, p, t, &r).await {
            Ok(f) => (f, r, true),
            Err(resp) => return resp,
        },
        Some(_) => return bad("format must be zip or dmsync"),
    };
    let size = if dmsync { file.metadata().map(|m| m.len()).unwrap_or(0) } else { r.size };
    let body = if req.method() == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::with_capacity(tokio::fs::File::from_std(file), 64 * 1024))
    };
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    let hv = |s: String| HeaderValue::from_str(&s).unwrap();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(if dmsync { "application/octet-stream" } else { "application/zip" }));
    h.insert(header::CONTENT_LENGTH, hv(size.to_string()));
    h.insert("x-save-rev", hv(r.rev.to_string()));
    h.insert("x-save-sha256", hv(r.zip_sha.clone()));
    h.insert("x-save-content", hv(r.content.clone()));
    h.insert("x-saved-at", hv(r.saved_at.to_string()));
    if dmsync {
        h.insert(header::CONTENT_DISPOSITION, hv("attachment; filename=\"save.dmsync\"".to_string()));
    } else {
        h.insert(header::CONTENT_DISPOSITION, hv(format!("attachment; filename=\"{p}-{t}-r{}.zip\"", r.rev)));
    }
    resp
}

fn archive_msg(e: &ArchiveError) -> String {
    e.to_string()
}

async fn put_data(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let (parts, body) = req.into_parts();
    let h = &parts.headers;
    // required headers
    let sha = hdr(h, "x-save-sha256").map(|s| s.trim().to_lowercase()).unwrap_or_default();
    let content = hdr(h, "x-save-content").map(|s| s.trim().to_lowercase()).unwrap_or_default();
    let base = hdr(h, "x-save-base-rev").and_then(|s| s.trim().parse::<u64>().ok());
    let Some(device) = device_of(h) else { return bad("X-Device is required") };
    if !is_hex(&sha, 64) || !is_hex(&content, 64) || base.is_none() {
        return bad("X-Save-Sha256, X-Save-Content (64 hex) and X-Save-Base-Rev (integer) are required");
    }
    let base = base.unwrap();
    let force = hdr(h, "x-save-force").map(|s| s.trim() == "1").unwrap_or(false);
    let saved_at = hdr(h, "x-saved-at").and_then(|s| s.trim().parse::<i64>().ok());
    let title_name = hdr(h, "x-title-name").map(|s| clean_text(&percent_encoding::percent_decode_str(s).decode_utf8_lossy(), 200)).filter(|s| !s.is_empty());

    if st.store.profile(p).is_none() {
        return jerr(StatusCode::NOT_FOUND, "profile not found (register the device first)");
    }
    // 1. lease
    if !force {
        if let Some(l) = st.store.held_by_other(p, t, &device) {
            st.store.log("refused", &device, p, t, None, &format!("423 locked by {}", l.device));
            return store_err(StoreError::Locked(l));
        }
    }
    // 2. stream with cap
    let up = match stream_to_tmp(&st, body, h).await {
        Ok(u) => u,
        Err(UploadError::TooBig) => return jerr(StatusCode::PAYLOAD_TOO_LARGE, "save too big"),
        Err(UploadError::Quota) => return jerr(StatusCode::PAYLOAD_TOO_LARGE, "storage quota exceeded"),
        Err(UploadError::Io(m)) => {
            tracing::warn!("upload failed: {m}");
            return jerr(StatusCode::INTERNAL_SERVER_ERROR, "upload failed");
        }
    };
    // 3. zip sha
    if up.sha256 != sha {
        return bad("sha256 mismatch");
    }
    let (st2, p2, t2) = (st.clone(), p.to_string(), t.to_string());
    let dev_log = device.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Commit, Response> {
        // 4. valid zip + meta, applicationID == title
        let ins = inspect_zip(&up.tmp.path, st2.cfg.max_bytes.saturating_mul(4)).map_err(|e| bad(&archive_msg(&e)))?;
        if ins.meta.title_hex() != t2 {
            return Err(bad("applicationID in .nx_save_meta.bin does not match the title"));
        }
        // 5. content hash
        if ins.content != content {
            return Err(bad("content hash mismatch"));
        }
        if let Some(n) = &title_name {
            st2.store.set_title(&t2, Some(n), &[]).map_err(store_err)?;
        }
        // 6. under the save mutex: unchanged / conflict / new revision
        st2.store
            .commit(
                &CommitReq {
                    profile: p2,
                    title: t2,
                    zip_sha: up.sha256.clone(),
                    content: ins.content.clone(),
                    size: up.size,
                    base_rev: base,
                    force,
                    device,
                    uid: ins.meta.uid_hex(),
                    saved_at,
                    note: String::new(),
                    coalesce: None,
                },
                &up.tmp.path,
            )
            .map_err(store_err)
    })
    .await;
    match res {
        Ok(Ok(c)) => {
            if !c.unchanged() {
                st.store.log("upload", &dev_log, p, t, Some(c.rev().rev), if force { "force" } else { "" });
            }
            commit_resp(&c)
        }
        Ok(Err(r)) => {
            if r.status() == StatusCode::CONFLICT {
                st.store.log("refused", &dev_log, p, t, None, "409 conflict (base revision is not the head)");
            }
            r
        }
        Err(_) => jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

fn commit_json(c: &Commit) -> Value {
    let r = c.rev();
    let mut v = json!({"ok":true,"rev":r.rev,"zip_sha":r.zip_sha,"content":r.content,"unchanged":c.unchanged(),"revision":r});
    if let Commit::Replaced(_, old) = c {
        v["replaced"] = json!(old);
    }
    v
}

fn commit_resp(c: &Commit) -> Response {
    json(StatusCode::OK, commit_json(c))
}

fn lease(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    if *req.method() == Method::DELETE && auth_parts(req.headers(), "Basic").is_some() {
        // admin (web UI): clears whoever holds the lease
        let cleared = st.store.clear_lease(p, t);
        if let Some(l) = &cleared {
            st.store.log("lease_clear", "web", p, t, None, &format!("held by {}", l.device));
        }
        return json(StatusCode::OK, json!({"ok":true,"cleared":cleared.is_some()}));
    }
    let Some(dev) = device_of(req.headers()) else { return bad("X-Device is required") };
    match *req.method() {
        Method::POST => match st.store.take_lease(p, t, &dev) {
            Ok(l) => json(StatusCode::OK, json!({"ok":true,"device":l.device,"expires":l.expires})),
            Err(e) => store_err(e),
        },
        Method::DELETE => {
            st.store.release_lease(p, t, &dev);
            json(StatusCode::OK, json!({"ok":true}))
        }
        _ => jerr(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    }
}

async fn rollback(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let rev = match query(&req, "rev").and_then(|s| s.parse::<u64>().ok()) {
        Some(n) if n > 0 => n,
        _ => return bad("rev required"),
    };
    let dev = device_of(req.headers()).unwrap_or_else(|| "web".into());
    let (p, t) = (p.to_string(), t.to_string());
    let st_log = st.clone();
    let (p_log, t_log, dev_log) = (p.clone(), t.clone(), dev.clone());
    match tokio::task::spawn_blocking(move || st.store.rollback(&p, &t, rev, &dev)).await {
        Ok(Ok(c)) => {
            if !c.unchanged() {
                st_log.store.log("rollback", &dev_log, &p_log, &t_log, Some(c.rev().rev), &format!("to r{rev}"));
            }
            commit_resp(&c)
        }
        Ok(Err(e)) => store_err(e),
        Err(_) => jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn delete_rev(st: St, req: Request, p: &str, t: &str, n: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let Ok(rev) = n.parse::<u64>() else { return bad("invalid rev") };
    match st.store.delete_rev(p, t, rev) {
        Ok(()) => {
            st.store.log("delete_rev", &device_of(req.headers()).unwrap_or_else(|| "web".into()), p, t, Some(rev), "");
            json(StatusCode::OK, json!({"ok":true}))
        }
        Err(e) => store_err(e),
    }
}

async fn put_title(st: St, req: Request, t: &str) -> Response {
    if !valid_title(t) {
        return bad("invalid title");
    }
    let b: Value = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = b.get("name").and_then(|v| v.as_str()).map(|s| clean_text(s, 200)).filter(|s| !s.is_empty());
    let aliases: Vec<String> = b
        .get("aliases")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| clean_text(s, 128)).filter(|s| !s.is_empty() && !is_hex(&s.to_lowercase(), 16)).collect())
        .unwrap_or_default();
    if name.is_none() && aliases.is_empty() {
        return bad("name required");
    }
    match st.store.set_title(t, name.as_deref(), &aliases) {
        Ok(()) => json(StatusCode::OK, json!({"ok":true})),
        Err(e) => store_err(e),
    }
}

// ---------------- save management (DESIGN 8.6) ----------------

fn require_basic(req: &Request) -> Result<(), Response> {
    if crate::app::is_web(req) { Ok(()) } else { Err(jerr(StatusCode::FORBIDDEN, "this needs the web login")) }
}

/// Encodes a revision as `save.dmsync` into an unlinked temp file and returns it opened.
async fn revision_as_dmsync(st: &St, p: &str, t: &str, r: &crate::store::Revision) -> Result<std::fs::File, Response> {
    let blob = st.store.blob_path(p, t, r.rev);
    let tmp = st.store.tmp_path("dmx");
    let tid = u64::from_str_radix(t, 16).unwrap_or(0);
    let (tmp2, saved_at) = (tmp.clone(), r.saved_at);
    let res = tokio::task::spawn_blocking(move || {
        crate::dmsync::encode_zip_file(&blob, tid, saved_at, &tmp2)?;
        std::fs::File::open(&tmp2).map_err(|e| crate::dmsync::DmsyncError::Io(e.to_string()))
    })
    .await;
    let _ = std::fs::remove_file(&tmp); // the open handle keeps the data
    match res {
        Ok(Ok(f)) => Ok(f),
        Ok(Err(e)) => {
            tracing::warn!("dmsync export of {p}/{t} r{} failed: {e}", r.rev);
            Err(jerr(StatusCode::INTERNAL_SERVER_ERROR, "cannot export this revision as save.dmsync"))
        }
        Err(_) => Err(jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error")),
    }
}

fn nx2apple_get(st: &St) -> Response {
    let g = st.store.nx2apple_group();
    let name = g.as_deref().and_then(|g| st.store.profile(g)).map(|p| p.name);
    json(StatusCode::OK, json!({"group":g,"name":name,"path":"/nx2apple/"}))
}

async fn nx2apple_put(st: St, req: Request) -> Response {
    if let Err(r) = require_basic(&req) {
        return r;
    }
    let b: Value = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let g = match b.get("group") {
        Some(Value::Null) | None => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return bad("group must be a group id or null"),
    };
    if g.as_deref().is_some_and(|g| !valid_slug(g)) {
        return bad("invalid group");
    }
    if let Err(e) = st.store.set_nx2apple_group(g.as_deref()) {
        return store_err(e);
    }
    st.store.log("nx2apple_config", "web", g.as_deref().unwrap_or(""), "", None, if g.is_some() { "on" } else { "off" });
    nx2apple_get(&st)
}

fn stats(st: St) -> Response {
    let now = st.store.now();
    let mut v = st.store.usage();
    let (_, map) = st.store.profiles();
    let mut devices: Vec<Value> = st
        .pairing
        .list()
        .into_iter()
        .map(|d| {
            let members: Vec<Value> = map.iter().filter(|m| m.device == d.device).map(|m| json!({"uid":m.uid,"nickname":m.nickname,"group":m.profile})).collect();
            json!({"device":d.device,"created":d.created,"last_seen":d.last_seen,"online":d.last_seen > 0 && now - d.last_seen < ONLINE_SECS,"members":members})
        })
        .collect();
    // devices that registered users without a pairing record (master token)
    let known: Vec<String> = devices.iter().filter_map(|d| d["device"].as_str().map(String::from)).collect();
    let mut extra: Vec<&str> = map.iter().map(|m| m.device.as_str()).filter(|d| !known.iter().any(|k| k == d)).collect();
    extra.sort();
    extra.dedup();
    for d in extra {
        let members: Vec<Value> = map.iter().filter(|m| m.device == d).map(|m| json!({"uid":m.uid,"nickname":m.nickname,"group":m.profile})).collect();
        devices.push(json!({"device":d,"created":0,"last_seen":0,"online":false,"members":members}));
    }
    v["now"] = json!(now);
    v["devices"] = Value::Array(devices);
    json(StatusCode::OK, v)
}

/// A device counts as online when it was seen less than this many seconds ago.
const ONLINE_SECS: i64 = 300;

#[derive(Deserialize)]
struct DeleteGame {
    #[serde(default)]
    confirm: String,
}

async fn delete_game(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    if let Err(r) = require_basic(&req) {
        return r;
    }
    let b: DeleteGame = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.confirm.trim().to_lowercase() != t {
        return bad("confirm must be the title id of this game");
    }
    let rev = st.store.read_index(p, t).ok().flatten().map(|ix| ix.rev);
    match st.store.trash_game(p, t) {
        Ok(path) => {
            st.store.log("delete_game", "web", p, t, rev, &path);
            json(StatusCode::OK, json!({"ok":true,"trash":path}))
        }
        Err(e) => store_err(e),
    }
}

async fn edit_rev(st: St, req: Request, p: &str, t: &str, n: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let Ok(rev) = n.parse::<u64>() else { return bad("invalid rev") };
    let dev = device_of(req.headers()).unwrap_or_else(|| "web".into());
    let b: Value = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let note = match b.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, 200)),
        Some(_) => return bad("note must be a string"),
    };
    let pinned = match b.get("pinned") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(x)) => Some(*x),
        Some(_) => return bad("pinned must be a boolean"),
    };
    if note.is_none() && pinned.is_none() {
        return bad("note or pinned required");
    }
    match st.store.edit_rev(p, t, rev, note.as_deref(), pinned) {
        Ok(r) => {
            if let Some(x) = pinned {
                st.store.log("pin", &dev, p, t, Some(rev), if x { "pinned" } else { "unpinned" });
            }
            if let Some(n) = &note {
                st.store.log("note", &dev, p, t, Some(rev), n);
            }
            json(StatusCode::OK, json!({"ok":true,"revision":r}))
        }
        Err(e) => store_err(e),
    }
}

fn want_force(req: &Request) -> bool {
    query(req, "force").as_deref() == Some("1") || hdr(req.headers(), "x-save-force").is_some_and(|s| s.trim() == "1")
}

async fn upload(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    if st.store.profile(p).is_none() {
        return jerr(StatusCode::NOT_FOUND, "group not found");
    }
    let force = want_force(&req);
    if !force {
        if let Some(l) = st.store.lease(p, t) {
            st.store.log("refused", "web", p, t, None, &format!("423 locked by {}", l.device));
            return store_err(StoreError::Locked(l));
        }
    }
    let saved_at = hdr(req.headers(), "x-saved-at").and_then(|s| s.trim().parse::<i64>().ok());
    let (parts, body) = req.into_parts();
    let up = match stream_to_tmp(&st, body, &parts.headers).await {
        Ok(u) => u,
        Err(UploadError::TooBig) => return jerr(StatusCode::PAYLOAD_TOO_LARGE, "save too big"),
        Err(UploadError::Quota) => return jerr(StatusCode::PAYLOAD_TOO_LARGE, "storage quota exceeded"),
        Err(UploadError::Io(m)) => {
            tracing::warn!("web upload failed: {m}");
            return jerr(StatusCode::INTERNAL_SERVER_ERROR, "upload failed");
        }
    };
    let mut magic = [0u8; 8];
    let n = std::fs::File::open(&up.tmp.path).and_then(|mut f| f.read(&mut magic)).unwrap_or(0);
    let is_dmsync = n >= 8 && &magic == crate::dmsync::MAGIC;
    let is_zip = n >= 4 && magic.starts_with(b"PK");
    if !is_dmsync && !is_zip {
        return bad("unrecognised file: expected a JKSV zip or a save.dmsync");
    }
    let (st2, p2, t2) = (st.clone(), p.to_string(), t.to_string());
    let res = tokio::task::spawn_blocking(move || -> Result<Commit, Response> {
        if is_dmsync {
            return crate::nx2apple::ingest_dmsync(
                &st2.store,
                &up.tmp.path,
                &crate::nx2apple::IngestOpts { group: &p2, title: &t2, device: "web", note_prefix: "dmsync", coalesce: false, ignore_lease: true },
            )
            .map_err(|e| match e {
                crate::nx2apple::IngestError::Store(s) => store_err(s),
                crate::nx2apple::IngestError::Locked(l) => store_err(StoreError::Locked(l)),
                e => jerr(e.status(), &e.message()),
            });
        }
        let ins = inspect_zip(&up.tmp.path, st2.cfg.max_bytes.saturating_mul(4)).map_err(|e| bad(&archive_msg(&e)))?;
        if ins.meta.title_hex() != t2 {
            return Err(bad("applicationID in .nx_save_meta.bin does not match the title"));
        }
        st2.store
            .commit(
                &CommitReq {
                    profile: p2,
                    title: t2,
                    zip_sha: up.sha256.clone(),
                    content: ins.content.clone(),
                    size: up.size,
                    base_rev: 0,
                    force: true,
                    device: "web".into(),
                    uid: ins.meta.uid_hex(),
                    saved_at,
                    note: String::new(),
                    coalesce: None,
                },
                &up.tmp.path,
            )
            .map_err(store_err)
    })
    .await;
    match res {
        Ok(Ok(c)) => {
            if !c.unchanged() {
                st.store.log("web_upload", "web", p, t, Some(c.rev().rev), if is_dmsync { "save.dmsync" } else { "zip" });
            }
            let mut v = commit_json(&c);
            v["format"] = json!(if is_dmsync { "dmsync" } else { "zip" });
            json(StatusCode::OK, v)
        }
        Ok(Err(r)) => r,
        Err(_) => jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn copy(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    #[derive(Deserialize)]
    struct B {
        to_group: String,
        #[serde(default)]
        force: bool,
    }
    let force = want_force(&req);
    let b: B = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !valid_slug(&b.to_group) {
        return bad("invalid to_group");
    }
    if b.to_group == p {
        return bad("to_group is the same group");
    }
    let (Some(from), Some(to)) = (st.store.profile(p), st.store.profile(&b.to_group)) else {
        return jerr(StatusCode::NOT_FOUND, "group not found");
    };
    if !(force || b.force) {
        if let Some(l) = st.store.lease(&to.id, t) {
            st.store.log("refused", "web", &to.id, t, None, &format!("423 locked by {}", l.device));
            return store_err(StoreError::Locked(l));
        }
    }
    let st2 = st.clone();
    let (to2, t2) = (to.clone(), t.to_string());
    match tokio::task::spawn_blocking(move || st2.store.copy_head(&from, &to2, &t2, "web")).await {
        Ok(Ok(c)) => {
            if !c.unchanged() {
                st.store.log("copy", "web", &to.id, t, Some(c.rev().rev), &format!("from {p}"));
            }
            commit_resp(&c)
        }
        Ok(Err(e)) => store_err(e),
        Err(_) => jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn diff(st: St, req: Request, p: &str, t: &str) -> Response {
    if let Err(r) = check_ids(p, t) {
        return r;
    }
    let a = query(&req, "a").and_then(|s| s.parse::<u64>().ok()).filter(|n| *n > 0);
    let b_arg = query(&req, "b");
    let Some(a) = a else { return bad("a (revision number) required") };
    let ix = match st.store.read_index(p, t) {
        Ok(Some(ix)) => ix,
        Ok(None) => return jerr(StatusCode::NOT_FOUND, "save not found"),
        Err(e) => return store_err(e),
    };
    let b = match b_arg {
        None => ix.rev,
        Some(s) => match s.parse::<u64>() {
            Ok(n) if n > 0 => n,
            _ => return bad("invalid b"),
        },
    };
    if ix.find(a).is_none() || ix.find(b).is_none() {
        return jerr(StatusCode::NOT_FOUND, "revision not found");
    }
    let (pa, pb) = (st.store.blob_path(p, t, a), st.store.blob_path(p, t, b));
    let cap = st.cfg.max_bytes.saturating_mul(4);
    let res = tokio::task::spawn_blocking(move || Ok::<_, ArchiveError>((crate::archive::file_digests(&pa, cap)?, crate::archive::file_digests(&pb, cap)?))).await;
    let (fa, fb) = match res {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return bad(&archive_msg(&e)),
        Err(_) => return jerr(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    };
    let (mut added, mut removed, mut changed, mut same) = (vec![], vec![], vec![], 0u64);
    for (path, (size, sha)) in &fb {
        match fa.get(path) {
            None => added.push(json!({"path":path,"size":size,"sha256":sha})),
            Some((sa, sha_a)) if sha_a == sha && sa == size => same += 1,
            Some((sa, sha_a)) => changed.push(json!({"path":path,"size_a":sa,"size_b":size,"sha_a":sha_a,"sha_b":sha})),
        }
    }
    for (path, (size, sha)) in &fa {
        if !fb.contains_key(path) {
            removed.push(json!({"path":path,"size":size,"sha256":sha}));
        }
    }
    let total = |m: &std::collections::BTreeMap<String, (u64, String)>| json!({"files":m.len(),"size":m.values().map(|v| v.0).sum::<u64>()});
    json(
        StatusCode::OK,
        json!({"a":a,"b":b,"added":added,"removed":removed,"changed":changed,"same":same,"totals":{"a":total(&fa),"b":total(&fb)}}),
    )
}

// ---------------- deleting members and groups (DESIGN 8.7) ----------------

#[derive(Deserialize, Default)]
struct DeleteGroup {
    #[serde(default)]
    with_saves: bool,
    #[serde(default)]
    confirm: String,
}

async fn delete_group(st: St, req: Request, id: &str) -> Response {
    if !valid_slug(id) {
        return bad("invalid group");
    }
    let basic = require_basic(&req);
    let Ok(raw) = axum::body::to_bytes(req.into_body(), 4096).await else { return bad("body too large or unreadable") };
    let b: DeleteGroup = if raw.iter().all(|c| c.is_ascii_whitespace()) {
        DeleteGroup::default()
    } else {
        match serde_json::from_slice::<Option<DeleteGroup>>(&raw) {
            Ok(b) => b.unwrap_or_default(),
            Err(e) => return bad(&format!("invalid JSON: {e}")),
        }
    };
    let Some(g) = st.store.profile(id) else { return jerr(StatusCode::NOT_FOUND, "group not found") };
    if b.with_saves {
        if let Err(r) = basic {
            return r;
        }
        if b.confirm.trim() != g.name {
            return bad("confirm must be the exact group name");
        }
    }
    match st.store.delete_group(id, b.with_saves) {
        Ok(trash) => {
            let detail = if trash.is_empty() { g.name.clone() } else { format!("{} (saves to trash: {})", g.name, trash.len()) };
            st.store.log("group_delete", "web", id, "", None, &detail);
            json(StatusCode::OK, json!({"ok":true,"group":{"id":id,"name":g.name,"saves":trash.len(),"trash":trash}}))
        }
        Err(e) => store_err(e),
    }
}

#[derive(Deserialize)]
struct DeleteMember {
    device: String,
    uid: String,
    #[serde(default)]
    drop_empty_groups: bool,
}

/// JSON for the members and groups an operation removed (shared with the device endpoints).
pub fn removal_json(rem: &crate::store::MemberRemoval) -> (Value, Value) {
    let members: Vec<Value> = rem.members.iter().map(|m| json!({"device":m.device,"uid":m.uid,"nickname":m.nickname,"group":m.profile})).collect();
    let groups: Vec<Value> = rem.groups.iter().map(|g| json!({"id":g.id,"name":g.name,"saves":g.trash.len(),"trash":g.trash})).collect();
    (Value::Array(members), Value::Array(groups))
}

/// Writes the activity entries for a removal: one `group_delete` per dropped group.
pub fn log_dropped(st: &Tenant, device: &str, rem: &crate::store::MemberRemoval) {
    for g in &rem.groups {
        st.store.log("group_delete", device, &g.id, "", None, &format!("{} (empty group, saves to trash: {})", g.name, g.trash.len()));
    }
}

async fn delete_member(st: St, req: Request) -> Response {
    if let Err(r) = require_basic(&req) {
        return r;
    }
    let b: DeleteMember = match read_json(req.into_body()).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.device.trim().is_empty() || !valid_uid(&b.uid) {
        return bad("device and a valid uid are required");
    }
    match st.store.remove_members(&b.device, Some(&b.uid), b.drop_empty_groups) {
        Ok(rem) if rem.members.is_empty() => jerr(StatusCode::NOT_FOUND, "member not found"),
        Ok(rem) => {
            let m = &rem.members[0];
            st.store.log("member_delete", &m.device, &m.profile, "", None, &format!("{} {}", m.uid, m.nickname));
            log_dropped(&st, "web", &rem);
            let (members, groups) = removal_json(&rem);
            json(StatusCode::OK, json!({"ok":true,"members":members,"groups":groups}))
        }
        Err(e) => store_err(e),
    }
}
