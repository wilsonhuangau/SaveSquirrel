//! Per-device tokens and the on-console pairing flow (DESIGN section 7, server part).

use crate::app::{ct_eq, is_web, jerr, json};
use crate::tenant::Tenant;
use crate::archive::hex;
use crate::store::write_atomic;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

const CODE_TTL: i64 = 600;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DeviceRec {
    pub device: String,
    pub token_sha256: String,
    pub created: i64,
    pub last_seen: i64,
    /// Group the first user registered after pairing joins (DESIGN 8.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_group: Option<String>,
}

/// Group chosen when the code was started.
#[derive(Clone, Debug)]
pub enum GroupSpec {
    Existing(String),
    New(String),
}

struct Code {
    code: String,
    expires: i64,
    group: Option<GroupSpec>,
}

#[derive(Default)]
struct Inner {
    devices: Vec<DeviceRec>,
    revoked: Vec<String>,
    code: Option<Code>,
}

pub struct Pairing {
    dir: PathBuf,
    /// account id: new tokens are `<prefix>.<hex>` (DESIGN 9.1)
    prefix: String,
    inner: Mutex<Inner>,
}

pub enum TokenCheck {
    Device(String),
    Revoked,
    Unknown,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

use crate::accounts::{random_bytes, sha};

pub fn valid_device_name(n: &str) -> bool {
    let n = n.trim();
    !n.is_empty() && n.chars().count() <= 32 && !n.chars().any(|c| c.is_control() || c == '/')
}

impl Pairing {
    pub fn new(dir: &std::path::Path, prefix: &str) -> Pairing {
        let mut i = Inner::default();
        if let Ok(b) = std::fs::read(dir.join("devices.json")) {
            i.devices = serde_json::from_slice(&b).unwrap_or_default();
        }
        if let Ok(b) = std::fs::read(dir.join("revoked.json")) {
            i.revoked = serde_json::from_slice(&b).unwrap_or_default();
        }
        Pairing { dir: dir.to_path_buf(), prefix: prefix.to_string(), inner: Mutex::new(i) }
    }

    fn save_devices(&self, i: &Inner) {
        if let Err(e) = write_atomic(&self.dir.join("devices.json"), &serde_json::to_vec_pretty(&i.devices).unwrap()) {
            tracing::error!("devices.json: {e}");
        }
    }
    fn save_revoked(&self, i: &mut Inner) {
        let n = i.revoked.len();
        if n > 200 {
            i.revoked.drain(..n - 200);
        }
        if let Err(e) = write_atomic(&self.dir.join("revoked.json"), &serde_json::to_vec(&i.revoked).unwrap()) {
            tracing::error!("revoked.json: {e}");
        }
    }

    /// Checks a bearer token against the device tokens (constant time per comparison).
    pub fn check(&self, token: &str, now: i64) -> TokenCheck {
        let h = sha(token);
        let mut i = lock(&self.inner);
        let mut hit = None;
        for (n, d) in i.devices.iter().enumerate() {
            if ct_eq(&d.token_sha256, &h) {
                hit = Some(n);
            }
        }
        if let Some(n) = hit {
            if now - i.devices[n].last_seen >= 60 {
                i.devices[n].last_seen = now;
                self.save_devices(&i);
            }
            return TokenCheck::Device(i.devices[n].device.clone());
        }
        if i.revoked.iter().any(|r| ct_eq(r, &h)) { TokenCheck::Revoked } else { TokenCheck::Unknown }
    }

    pub fn list(&self) -> Vec<DeviceRec> {
        lock(&self.inner).devices.clone()
    }

    pub fn revoke(&self, device: &str) -> bool {
        let mut i = lock(&self.inner);
        let Some(n) = i.devices.iter().position(|d| d.device == device) else { return false };
        let d = i.devices.remove(n);
        i.revoked.push(d.token_sha256);
        self.save_devices(&i);
        self.save_revoked(&mut i);
        true
    }

    pub fn pending_group(&self, device: &str) -> Option<String> {
        lock(&self.inner).devices.iter().find(|d| d.device == device).and_then(|d| d.pending_group.clone())
    }

    pub fn set_pending_group(&self, device: &str, group: Option<String>) {
        let mut i = lock(&self.inner);
        if let Some(d) = i.devices.iter_mut().find(|d| d.device == device) {
            if d.pending_group != group {
                d.pending_group = group;
                self.save_devices(&i);
            }
        }
    }

    /// New code; `taken` says whether another tenant uses a code right now.
    pub fn start(&self, now: i64, group: Option<GroupSpec>, taken: &dyn Fn(&str) -> bool) -> (String, i64) {
        let mut code;
        loop {
            let n = u32::from_le_bytes(random_bytes::<4>()) % 1_000_000;
            code = format!("{n:06}");
            if !taken(&code) {
                break;
            }
        }
        let expires = now + CODE_TTL;
        lock(&self.inner).code = Some(Code { code: code.clone(), expires, group });
        (code, expires)
    }

    /// The active code, if any (pairing codes are unique across tenants).
    pub fn active_code(&self, now: i64) -> Option<String> {
        lock(&self.inner).code.as_ref().filter(|c| c.expires > now).map(|c| c.code.clone())
    }

    /// Redeems the code if it is this tenant's active one: Some((token, group)).
    pub fn try_redeem(&self, code: &str, device: &str, now: i64) -> Option<(String, Option<GroupSpec>)> {
        let mut i = lock(&self.inner);
        let ok = matches!(&i.code, Some(c) if c.expires > now && ct_eq(&c.code, code));
        if !ok {
            return None;
        }
        let group = i.code.take().and_then(|c| c.group);
        let token = format!("{}.{}", self.prefix, hex(&random_bytes::<32>()));
        if let Some(n) = i.devices.iter().position(|d| d.device == device) {
            let old = i.devices.remove(n);
            i.revoked.push(old.token_sha256);
            self.save_revoked(&mut i);
        }
        i.devices.push(DeviceRec { device: device.to_string(), token_sha256: sha(&token), created: now, last_seen: 0, pending_group: None });
        self.save_devices(&i);
        Some((token, group))
    }

    pub fn is_known(&self, device: &str) -> bool {
        lock(&self.inner).devices.iter().any(|d| d.device == device)
    }
}

/// After a successful redeem: set the pending group and log.
pub fn after_pair(st: &Tenant, device: &str, spec: Option<GroupSpec>) {
    let gid = match spec {
        Some(GroupSpec::Existing(id)) => st.store.profile(&id).map(|g| g.id),
        Some(GroupSpec::New(name)) => st.store.create_group(&name).ok().map(|g| g.id),
        None => None,
    };
    st.pairing.set_pending_group(device, gid.clone());
    st.store.log("pair", device, gid.as_deref().unwrap_or(""), "", None, "");
}

/// `/api/v2/pair`, `/pair/start`, `/devices[/{device}]`. Auth is done by the caller.
pub async fn handle(app: Arc<crate::app::AppState>, st: Arc<Tenant>, req: Request, rest: &str) -> Response {
    let now = st.store.now();
    let m = req.method().clone();
    match (rest, m) {
        ("/pair/start", Method::POST) => {
            let spec = match pair_group(&st, req).await {
                Ok(s) => s,
                Err(r) => return r,
            };
            let max = st.max_devices();
            if max > 0 && st.pairing.list().len() >= max as usize {
                return jerr(StatusCode::FORBIDDEN, &format!("device limit reached ({max})"));
            }
            let (code, expires) = st.pairing.start(now, spec, &|c| app.code_taken(c, &st.id));
            json(StatusCode::OK, json!({"code":code,"expires":expires}))
        }
        ("/devices", Method::GET) => {
            let l: Vec<_> = st.pairing.list().into_iter().map(|d| json!({"device":d.device,"created":d.created,"last_seen":d.last_seen,"pending_group":d.pending_group})).collect();
            json(StatusCode::OK, json!({ "devices": l }))
        }
        ("/devices/delete", Method::POST) => {
            if !is_web(&req) {
                return jerr(StatusCode::FORBIDDEN, "this needs the web login");
            }
            #[derive(Deserialize)]
            struct B {
                #[serde(default)]
                devices: Vec<String>,
                #[serde(default)]
                purge: bool,
                #[serde(default)]
                drop_empty_groups: bool,
            }
            let Ok(b) = axum::body::to_bytes(req.into_body(), 1 << 16).await else { return jerr(StatusCode::BAD_REQUEST, "bad body") };
            let Ok(b) = serde_json::from_slice::<B>(&b) else { return jerr(StatusCode::BAD_REQUEST, "devices required") };
            if b.devices.is_empty() || b.devices.len() > 200 {
                return jerr(StatusCode::BAD_REQUEST, "devices: 1..200 names required");
            }
            let mut out = Out::default();
            let mut not_found = vec![];
            for d in &b.devices {
                match delete_device(&st, d, b.purge, b.drop_empty_groups, &mut out) {
                    Ok(true) => {}
                    Ok(false) => not_found.push(d.clone()),
                    Err(r) => return r,
                }
            }
            let mut v = out.json();
            v["not_found"] = json!(not_found);
            json(StatusCode::OK, v)
        }
        (p, Method::DELETE) if p.starts_with("/devices/") => {
            let name = percent_encoding::percent_decode_str(&p["/devices/".len()..]).decode_utf8_lossy().to_string();
            let purge = req.uri().query().is_some_and(|q| q.split('&').any(|kv| matches!(kv, "purge=1" | "purge=true")));
            let drop = req.uri().query().is_some_and(|q| q.split('&').any(|kv| matches!(kv, "drop_empty_groups=1" | "drop_empty_groups=true")));
            let mut out = Out::default();
            match delete_device(&st, &name, purge, drop, &mut out) {
                Ok(true) => json(StatusCode::OK, out.json()),
                Ok(false) => jerr(StatusCode::NOT_FOUND, "device not found"),
                Err(r) => r,
            }
        }
        _ => jerr(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    }
}

/// Optional body of `/pair/start`: `{group}` (existing id) or `{group_name}` (new group).
async fn pair_group(st: &Tenant, req: Request) -> Result<Option<GroupSpec>, Response> {
    let b = axum::body::to_bytes(req.into_body(), 4096).await.map_err(|_| jerr(StatusCode::BAD_REQUEST, "bad body"))?;
    if b.iter().all(|c| c.is_ascii_whitespace()) {
        return Ok(None);
    }
    let v: serde_json::Value = serde_json::from_slice(&b).map_err(|_| jerr(StatusCode::BAD_REQUEST, "invalid JSON"))?;
    if let Some(g) = v.get("group").and_then(|g| g.as_str()).filter(|g| !g.is_empty()) {
        return match st.store.profile(g) {
            Some(p) => Ok(Some(GroupSpec::Existing(p.id))),
            None => Err(jerr(StatusCode::NOT_FOUND, "group not found")),
        };
    }
    if let Some(n) = v.get("group_name").and_then(|g| g.as_str()) {
        let n: String = n.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(64).collect();
        if n.is_empty() {
            return Err(jerr(StatusCode::BAD_REQUEST, "group_name is empty"));
        }
        return Ok(Some(GroupSpec::New(n)));
    }
    Ok(None)
}

#[derive(Default)]
struct Out {
    devices: Vec<serde_json::Value>,
    members: Vec<serde_json::Value>,
    groups: Vec<serde_json::Value>,
}

impl Out {
    fn json(&self) -> serde_json::Value {
        json!({"ok":true,"devices":self.devices,"members":self.members,"groups":self.groups})
    }
}

/// DESIGN 8.7. Without `purge`: revoke the token only (404 when there is no pairing record).
/// With `purge`: revoke (if paired) + remove all members of the device (+ empty groups).
/// Ok(false) = nothing known under that name.
fn delete_device(st: &Tenant, name: &str, purge: bool, drop_empty: bool, out: &mut Out) -> Result<bool, Response> {
    if !purge {
        if !st.pairing.revoke(name) {
            return Ok(false);
        }
        st.store.log("device_revoke", name, "", "", None, "");
        out.devices.push(json!({"device":name,"revoked":true,"members":0}));
        return Ok(true);
    }
    let revoked = st.pairing.revoke(name);
    let rem = st.store.remove_members(name, None, drop_empty).map_err(|e| jerr(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:?}")))?;
    if !revoked && rem.members.is_empty() {
        return Ok(false);
    }
    let (members, groups) = crate::api::removal_json(&rem);
    for m in &rem.members {
        st.store.log("member_delete", name, &m.profile, "", None, &format!("{} {}", m.uid, m.nickname));
    }
    crate::api::log_dropped(st, name, &rem);
    st.store.log("device_delete", name, "", "", None, &format!("members: {}, groups deleted: {}", rem.members.len(), rem.groups.len()));
    out.devices.push(json!({"device":name,"revoked":revoked,"members":rem.members.len()}));
    out.members.extend(members.as_array().cloned().unwrap_or_default());
    out.groups.extend(groups.as_array().cloned().unwrap_or_default());
    Ok(true)
}
