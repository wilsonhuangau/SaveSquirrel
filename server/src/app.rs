//! HTTP plumbing: server-wide state, authentication, migration, routing, upload streaming.

use crate::accounts::{Accounts, Clock, User};
use crate::config::Config;
use crate::tenant::{TENANT_ENTRIES, Tenant};
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::io::AsyncWriteExt;

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_CSS: &str = include_str!("../web/app.css");
const APP_JS: &str = include_str!("../web/app.js");
const CHARTS_JS: &str = include_str!("../web/charts.js");

const PAIR_FAILS_PER_IP: usize = 5;
const PAIR_FAILS_GLOBAL: usize = 60;

/// Who is calling (a request extension set by the router).
#[derive(Clone, Debug)]
pub struct Auth {
    pub user: User,
    pub kind: AuthKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AuthKind {
    /// web session cookie (raw token)
    Session(String),
    /// Basic auth (scripts, WebDAV)
    Basic,
    /// paired console (device name)
    Device(String),
    /// SAVESYNC_TOKEN
    Master,
}

impl Auth {
    pub fn is_web(&self) -> bool {
        matches!(self.kind, AuthKind::Session(_) | AuthKind::Basic)
    }
}

/// True for a web login (session or Basic), false for consoles.
pub fn is_web(req: &Request) -> bool {
    req.extensions().get::<Auth>().is_some_and(|a| a.is_web())
}

pub fn auth_of(req: &Request) -> Option<Auth> {
    req.extensions().get::<Auth>().cloned()
}

pub struct AppState {
    pub cfg: Config,
    pub clock: Clock,
    pub accounts: Accounts,
    pub library: Arc<crate::library::Library>,
    tenants: Mutex<HashMap<String, Arc<Tenant>>>,
    pair_fails: Mutex<(HashMap<String, VecDeque<i64>>, VecDeque<i64>)>,
    pub started: i64,
}

fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// First start of phase 7: legacy data at the root moves into the first admin's tenant.
fn migrate(cfg: &Config, acc: &Accounts) -> Result<(), String> {
    let admin = acc.bootstrap_admin();
    let dest = cfg.data.join("users").join(&admin.id);
    std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut moved = 0;
    for e in TENANT_ENTRIES {
        let from = cfg.data.join(e);
        if from.exists() {
            let to = dest.join(e);
            if to.exists() {
                continue;
            }
            std::fs::rename(&from, &to).map_err(|er| format!("move {} -> {}: {er}", from.display(), to.display()))?;
            moved += 1;
        }
    }
    if moved > 0 {
        tracing::info!("migration: moved {moved} legacy data entries to users/{} (admin {})", admin.id, admin.username);
    }
    acc.audit("migrate", &admin.username, &format!("{moved} entries"));
    Ok(())
}

pub fn build(cfg: Config) -> Result<(Router, Arc<AppState>), String> {
    std::fs::create_dir_all(cfg.data.join("users")).map_err(|e| format!("{}: {e}", cfg.data.display()))?;
    let clock = Clock::default();
    let accounts = Accounts::open(&cfg.data, clock.clone(), &cfg.user, &cfg.pass);
    if !accounts.exists() {
        migrate(&cfg, &accounts)?;
    }
    let library = Arc::new(crate::library::Library::open(&cfg, clock.clone()));
    if let Some(r) = accounts.settings().titledb {
        library.set_regions(&r);
    }
    let st = Arc::new(AppState {
        cfg,
        clock: clock.clone(),
        accounts,
        library,
        tenants: Mutex::new(HashMap::new()),
        pair_fails: Mutex::new((HashMap::new(), VecDeque::new())),
        started: clock.now(),
    });
    // open the legacy owner now (consoles with old tokens) and fail early on a bad data dir
    if let Some(u) = st.accounts.legacy_owner() {
        st.tenant(&u.id)?;
    }
    st.maintenance();
    let router = Router::new().fallback(dispatch).with_state(st.clone());
    Ok((router, st))
}

impl AppState {
    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// The tenant of an account (opened on first use, then cached).
    pub fn tenant(&self, id: &str) -> Result<Arc<Tenant>, String> {
        if let Some(t) = lk(&self.tenants).get(id) {
            return Ok(t.clone());
        }
        if !crate::store::valid_slug(id) {
            return Err("bad account id".into());
        }
        let t = Arc::new(Tenant::open(&self.cfg, id, self.cfg.data.join("users").join(id), self.clock.clone())?);
        if let Some(u) = self.accounts.get(id) {
            t.set_limits(self.accounts.quota_bytes(&u), self.accounts.max_devices(&u));
        }
        let mut m = lk(&self.tenants);
        Ok(m.entry(id.to_string()).or_insert(t).clone())
    }

    /// Tenant of the legacy owner (master token, legacy device tokens, tests).
    pub fn admin(&self) -> Arc<Tenant> {
        let u = self.accounts.legacy_owner().expect("legacy owner");
        self.tenant(&u.id).expect("admin tenant")
    }

    pub fn forget_tenant(&self, id: &str) {
        lk(&self.tenants).remove(id);
    }

    pub fn loaded_tenants(&self) -> Vec<Arc<Tenant>> {
        lk(&self.tenants).values().cloned().collect()
    }

    /// Every account's tenant (opens them).
    pub fn all_tenants(&self) -> Vec<Arc<Tenant>> {
        self.accounts.users().iter().filter_map(|u| self.tenant(&u.id).ok()).collect()
    }

    /// Is a pairing code in use by another tenant?
    pub fn code_taken(&self, code: &str, except: &str) -> bool {
        let now = self.now();
        self.loaded_tenants().iter().any(|t| t.id != except && t.pairing.active_code(now).as_deref() == Some(code))
    }

    /// Housekeeping (startup, then hourly from `main`).
    pub fn maintenance(&self) {
        for t in self.all_tenants() {
            t.maintenance();
        }
        let n = crate::store::purge_old_dirs(&self.cfg.data.join("trash").join("users"), self.now(), crate::store::TRASH_DAYS);
        if n > 0 {
            tracing::info!("trash: purged {n} deleted account(s)");
        }
    }

    /// Titles known anywhere (saves, play time, names, console reports): what titledb
    /// parsing keeps.
    pub fn wanted_titles(&self) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for t in self.all_tenants() {
            for h in t.store.list_heads(None) {
                out.insert(h.title);
            }
            out.extend(t.store.title_ids());
            out.extend(t.play.titles());
        }
        out.extend(self.library.console_titles());
        out
    }

    fn pair_limited(&self, ip: &str) -> bool {
        let now = self.now();
        let mut g = lk(&self.pair_fails);
        let (per_ip, global) = &mut *g;
        while global.front().is_some_and(|t| now - *t >= 60) {
            global.pop_front();
        }
        if global.len() >= PAIR_FAILS_GLOBAL {
            return true;
        }
        let Some(q) = per_ip.get_mut(ip) else { return false };
        while q.front().is_some_and(|t| now - *t >= 60) {
            q.pop_front();
        }
        q.len() >= PAIR_FAILS_PER_IP
    }

    fn pair_fail(&self, ip: &str) {
        let now = self.now();
        let mut g = lk(&self.pair_fails);
        let (per_ip, global) = &mut *g;
        global.push_back(now);
        if per_ip.len() > 10_000 {
            per_ip.retain(|_, q| q.back().is_some_and(|t| now - *t < 60));
        }
        per_ip.entry(ip.to_string()).or_default().push_back(now);
    }
}

// ---------------- responses ----------------

pub fn json(code: StatusCode, v: serde_json::Value) -> Response {
    let mut r = Response::new(Body::from(serde_json::to_vec(&v).unwrap_or_default()));
    *r.status_mut() = code;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

pub fn jerr(code: StatusCode, msg: &str) -> Response {
    json(code, serde_json::json!({ "error": msg }))
}

pub fn text(code: StatusCode, msg: &str) -> Response {
    let mut r = Response::new(Body::from(msg.to_string()));
    *r.status_mut() = code;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r
}

pub fn empty(code: StatusCode) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = code;
    r
}

// ---------------- auth ----------------

fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

/// Constant-time string comparison (both sides are hashed first, so length does not leak).
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (x, y) = (digest(a), digest(b));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

pub fn auth_parts<'a>(h: &'a HeaderMap, scheme: &str) -> Option<&'a str> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (s, rest) = v.split_once(' ')?;
    if s.eq_ignore_ascii_case(scheme) { Some(rest.trim()) } else { None }
}

pub fn cookie<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for v in h.get_all(header::COOKIE) {
        let Ok(v) = v.to_str() else { continue };
        for part in v.split(';') {
            if let Some((k, val)) = part.trim().split_once('=') {
                if k == name {
                    return Some(val);
                }
            }
        }
    }
    None
}

pub const SESSION_COOKIE: &str = "ss_session";

/// Client IP: socket peer, or the first X-Forwarded-For entry behind a trusted proxy.
pub fn client_ip(st: &AppState, req: &Request) -> String {
    if st.cfg.trust_proxy {
        if let Some(f) = req.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(ip) = f.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
                return ip.to_string();
            }
        }
    }
    req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_else(|| "local".into())
}

/// Should cookies be `Secure`?
pub fn secure_request(st: &AppState, req: &Request) -> bool {
    st.cfg.public_url.starts_with("https://") || (st.cfg.trust_proxy && req.headers().get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https"))
}

fn denied(code: StatusCode, msg: &str, basic_challenge: bool) -> Response {
    let mut r = jerr(code, msg);
    if basic_challenge && code == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"SaveSquirrel\", charset=\"UTF-8\""));
    }
    r
}

#[derive(Clone, Copy)]
pub struct Allow {
    pub bearer: bool,
    pub session: bool,
    pub basic: bool,
}
pub const ALL: Allow = Allow { bearer: true, session: true, basic: true };
pub const WEB: Allow = Allow { bearer: false, session: true, basic: true };
pub const BASIC_ONLY: Allow = Allow { bearer: false, session: false, basic: true };

/// Basic auth with rate limiting (argon2 off the async threads).
pub async fn check_basic(st: &Arc<AppState>, ip: &str, b64: &str) -> Result<User, Response> {
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok().and_then(|r| String::from_utf8(r).ok());
    let Some((u, p)) = raw.as_deref().and_then(|r| r.split_once(':')) else { return Err(denied(StatusCode::UNAUTHORIZED, "unauthorized", true)) };
    let (u, p) = (u.trim().to_lowercase(), p.to_string());
    let (kip, kuser) = (format!("ip:{ip}"), format!("user:{u}"));
    if st.accounts.limited(&kip) || st.accounts.limited(&kuser) {
        return Err(jerr(StatusCode::TOO_MANY_REQUESTS, "too many failed logins, wait 10 minutes"));
    }
    let st2 = st.clone();
    let u2 = u.clone();
    let res = tokio::task::spawn_blocking(move || st2.accounts.basic(&u2, &p)).await.ok().flatten();
    match res {
        Some(user) => Ok(user),
        None => {
            st.accounts.fail(&kip);
            st.accounts.fail(&kuser);
            Err(denied(StatusCode::UNAUTHORIZED, "unauthorized", true))
        }
    }
}

/// Resolves the caller. Err = the 401/403/429 response.
pub fn authenticate<'a>(st: &'a Arc<AppState>, req: &Request, allow: Allow) -> impl std::future::Future<Output = Result<(Auth, Arc<Tenant>), Response>> + Send + 'a {
    let ip = client_ip(st, req);
    let (h, m) = (req.headers().clone(), req.method().clone());
    async move { authenticate_parts(st, &h, &m, ip, allow).await }
}

/// `authenticate` on the parts (a `&Request` cannot be held across an await: Body is not Sync).
pub async fn authenticate_parts(st: &Arc<AppState>, h: &HeaderMap, method: &Method, ip: String, allow: Allow) -> Result<(Auth, Arc<Tenant>), Response> {
    let auth = if let (true, Some(t)) = (allow.bearer, auth_parts(h, "Bearer")) {
        let t = t.to_string();
        let master = !st.cfg.token.is_empty() && ct_eq(&t, &st.cfg.token);
        let owner = match t.split_once('.') {
            _ if master => st.accounts.legacy_owner(),
            Some((id, _)) => st.accounts.get(id),
            None => st.accounts.legacy_owner(),
        };
        let Some(user) = owner else { return Err(jerr(StatusCode::UNAUTHORIZED, "unauthorized")) };
        let tenant = st.tenant(&user.id).map_err(|e| jerr(StatusCode::INTERNAL_SERVER_ERROR, &e))?;
        let kind = if master {
            AuthKind::Master
        } else {
            match tenant.pairing.check(&t, st.now()) {
                crate::pairing::TokenCheck::Device(d) => AuthKind::Device(d),
                crate::pairing::TokenCheck::Revoked => return Err(jerr(StatusCode::UNAUTHORIZED, "device revoked")),
                crate::pairing::TokenCheck::Unknown => return Err(jerr(StatusCode::UNAUTHORIZED, "unauthorized")),
            }
        };
        if user.disabled {
            return Err(jerr(StatusCode::UNAUTHORIZED, "account disabled"));
        }
        tenant.set_limits(st.accounts.quota_bytes(&user), st.accounts.max_devices(&user));
        return Ok((Auth { user, kind }, tenant));
    } else if let (true, Some(tok)) = (allow.session, cookie(h, SESSION_COOKIE)) {
        let Some(user) = st.accounts.session_user(tok) else { return Err(denied(StatusCode::UNAUTHORIZED, "not logged in", false)) };
        if method != Method::GET && method != Method::HEAD && h.get("x-savesync").is_none() {
            return Err(jerr(StatusCode::FORBIDDEN, "missing X-SaveSync header"));
        }
        Auth { user, kind: AuthKind::Session(tok.to_string()) }
    } else if let (true, Some(b)) = (allow.basic, auth_parts(h, "Basic")) {
        let user = check_basic(st, &ip, b).await?;
        Auth { user, kind: AuthKind::Basic }
    } else {
        return Err(denied(StatusCode::UNAUTHORIZED, "unauthorized", allow.basic && !allow.session));
    };
    if auth.user.disabled {
        return Err(jerr(StatusCode::UNAUTHORIZED, "account disabled"));
    }
    let tenant = st.tenant(&auth.user.id).map_err(|e| jerr(StatusCode::INTERNAL_SERVER_ERROR, &e))?;
    tenant.set_limits(st.accounts.quota_bytes(&auth.user), st.accounts.max_devices(&auth.user));
    Ok((auth, tenant))
}

// ---------------- routing ----------------

async fn dispatch(State(st): State<Arc<AppState>>, req: Request) -> Response {
    let t = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let device = req.headers().get("x-device").and_then(|v| std::str::from_utf8(v.as_bytes()).ok()).unwrap_or("").to_string();
    let mut resp = route(st, req).await;
    let h = resp.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    tracing::info!("{} {} {} dev={:?} {}ms", resp.status().as_u16(), method, path, device, t.elapsed().as_millis());
    resp
}

/// `/api/v2/pair` (no auth): finds the tenant by its active code.
async fn redeem(st: Arc<AppState>, req: Request) -> Response {
    #[derive(serde::Deserialize)]
    struct B {
        code: String,
        device: String,
    }
    if req.method() != Method::POST {
        return jerr(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let ip = client_ip(&st, &req);
    let Ok(b) = axum::body::to_bytes(req.into_body(), 4096).await else { return jerr(StatusCode::BAD_REQUEST, "bad body") };
    let Ok(b) = serde_json::from_slice::<B>(&b) else { return jerr(StatusCode::BAD_REQUEST, "code and device required") };
    let device = b.device.trim().to_string();
    if !crate::pairing::valid_device_name(&device) {
        return jerr(StatusCode::BAD_REQUEST, "invalid device name");
    }
    if st.pair_limited(&ip) {
        return jerr(StatusCode::TOO_MANY_REQUESTS, "too many attempts, wait a minute");
    }
    let now = st.now();
    let code = b.code.trim();
    for t in st.loaded_tenants() {
        if st.accounts.get(&t.id).is_none_or(|u| u.disabled) {
            continue;
        }
        if let Some((token, spec)) = t.pairing.try_redeem(code, &device, now) {
            crate::pairing::after_pair(&t, &device, spec);
            return json(StatusCode::OK, serde_json::json!({"token":token,"device":device}));
        }
    }
    st.pair_fail(&ip);
    jerr(StatusCode::FORBIDDEN, "invalid or expired code")
}

fn static_file(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/" | "/index.html" | "/login" => (INDEX_HTML, "text/html; charset=utf-8"),
        "/app.css" => (APP_CSS, "text/css; charset=utf-8"),
        "/app.js" => (APP_JS, "text/javascript; charset=utf-8"),
        "/charts.js" => (CHARTS_JS, "text/javascript; charset=utf-8"),
        _ => return None,
    })
}

async fn route(st: Arc<AppState>, mut req: Request) -> Response {
    let path = req.uri().path().to_string();
    if let Some(rest) = path.strip_prefix("/api/v2") {
        if rest.is_empty() || rest.starts_with('/') {
            let rest = rest.to_string();
            if rest == "/pair" {
                return redeem(st, req).await;
            }
            if rest == "/auth" || rest.starts_with("/auth/") {
                return crate::authapi::handle(st, req, &rest).await;
            }
            let admin = rest == "/admin" || rest.starts_with("/admin/");
            let web_only = admin || rest == "/pair/start" || (rest.starts_with("/devices") && rest != "/devices/register");
            let (auth, tenant) = match authenticate(&st, &req, if web_only { WEB } else { ALL }).await {
                Ok(a) => a,
                Err(r) => return r,
            };
            if admin && !auth.user.is_admin() {
                return jerr(StatusCode::FORBIDDEN, "admin only");
            }
            req.extensions_mut().insert(auth);
            if admin {
                return crate::admin::handle(st, req, &rest).await;
            }
            if web_only {
                return crate::pairing::handle(st, tenant, req, &rest).await;
            }
            if crate::libapi::claims(&rest) {
                return crate::libapi::handle(st, tenant, req, &rest).await;
            }
            return crate::api::handle(tenant, req, &rest).await;
        }
    }
    if path == "/dav" || path.starts_with("/dav/") || path == "/nx2apple" || path.starts_with("/nx2apple/") {
        let (auth, tenant) = match authenticate(&st, &req, BASIC_ONLY).await {
            Ok(a) => a,
            Err(r) => return r,
        };
        req.extensions_mut().insert(auth);
        return if path.starts_with("/dav") { crate::dav::handle(tenant, req).await } else { crate::nx2apple::handle(tenant, req).await };
    }
    if let Some(rest) = path.strip_prefix("/media/") {
        if let Err(r) = authenticate(&st, &req, WEB).await {
            return r;
        }
        return crate::library::media(st.library.clone(), rest.to_string()).await;
    }
    if let Some((body, ctype)) = static_file(&path) {
        if req.method() != Method::GET && req.method() != Method::HEAD {
            return text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n");
        }
        let mut r = Response::new(Body::from(body));
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if ctype.starts_with("text/html") {
            h.insert("content-security-policy", HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"));
            h.insert("x-frame-options", HeaderValue::from_static("DENY"));
        }
        return r;
    }
    text(StatusCode::NOT_FOUND, "not found\n")
}

// ---------------- uploads ----------------

/// A temp file that is removed on drop (a successful rename leaves nothing to remove).
pub struct TmpFile {
    pub path: PathBuf,
}
impl Drop for TmpFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub struct Uploaded {
    pub tmp: TmpFile,
    pub size: u64,
    pub sha256: String,
}

pub enum UploadError {
    TooBig,
    Quota,
    Io(String),
}

/// Streams a request body to a temp file, hashing it and enforcing the size cap and the
/// account's storage quota.
pub async fn stream_to_tmp(st: &Tenant, body: Body, headers: &HeaderMap) -> Result<Uploaded, UploadError> {
    let cap = st.cfg.max_bytes;
    if let Some(n) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()) {
        if n > cap {
            return Err(UploadError::TooBig);
        }
        if st.over_quota(n) {
            return Err(UploadError::Quota);
        }
    }
    let path = st.store.tmp_path("up");
    let mut file = tokio::fs::File::create(&path).await.map_err(|e| UploadError::Io(e.to_string()))?;
    let tmp = TmpFile { path };
    let mut h = Sha256::new();
    let mut size: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| UploadError::Io(e.to_string()))?;
        size += chunk.len() as u64;
        if size > cap {
            return Err(UploadError::TooBig);
        }
        h.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| UploadError::Io(e.to_string()))?;
    }
    file.flush().await.map_err(|e| UploadError::Io(e.to_string()))?;
    file.sync_all().await.map_err(|e| UploadError::Io(e.to_string()))?;
    if st.over_quota(size) {
        return Err(UploadError::Quota);
    }
    st.usage_changed();
    Ok(Uploaded { tmp, size, sha256: crate::archive::hex(&h.finalize()) })
}
