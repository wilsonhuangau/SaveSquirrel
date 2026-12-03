//! Accounts, web sessions, invites and login rate limiting (DESIGN 9.1).

use crate::app::ct_eq;
use crate::archive::hex;
use crate::store::{rand_hex8, write_atomic};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SESSION_TTL: i64 = 30 * 86400;
const BASIC_CACHE_SECS: i64 = 600;
const FAIL_WINDOW: i64 = 600;
const MAX_FAILS: usize = 10;

/// Shared clock (unix seconds + a test skew), used by every store and the accounts.
#[derive(Clone, Default)]
pub struct Clock(Arc<AtomicI64>);
impl Clock {
    pub fn now(&self) -> i64 {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        t + self.0.load(Ordering::Relaxed)
    }
    pub fn advance(&self, secs: i64) {
        self.0.fetch_add(secs, Ordering::Relaxed);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b
}

pub fn sha(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct User {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub display: String,
    pub role: Role,
    /// argon2id PHC string ("" = no password set)
    #[serde(default)]
    pub pw: String,
    /// the migrated admin: SAVESYNC_USER/SAVESYNC_PASS still log in
    #[serde(default)]
    pub env_password: bool,
    /// sha256 of the WebDAV password ("" = none)
    #[serde(default)]
    pub dav_sha: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub last_login: i64,
    #[serde(default)]
    pub disabled: bool,
    /// MiB, 0 = settings default
    #[serde(default)]
    pub quota_mb: u64,
    /// 0 = settings default
    #[serde(default)]
    pub max_devices: u32,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
    pub fn public(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id, "username": self.username, "display": if self.display.is_empty() { &self.username } else { &self.display },
            "role": self.role, "created": self.created, "last_login": self.last_login, "disabled": self.disabled,
            "quota_mb": self.quota_mb, "max_devices": self.max_devices, "dav_password_set": !self.dav_sha.is_empty(),
            "env_password": self.env_password,
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Registration {
    Open,
    Invite,
    Closed,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    pub registration: Registration,
    /// MiB per account, 0 = unlimited
    #[serde(default)]
    pub default_quota_mb: u64,
    /// devices per account, 0 = unlimited
    #[serde(default)]
    pub default_max_devices: u32,
    #[serde(default = "default_site")]
    pub site_name: String,
    /// titledb regions; None = from SAVESYNC_TITLEDB
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titledb: Option<String>,
}
fn default_site() -> String {
    "囤囤鼠".into()
}
impl Default for Settings {
    fn default() -> Self {
        Settings { registration: Registration::Closed, default_quota_mb: 0, default_max_devices: 0, site_name: default_site(), titledb: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Invite {
    pub code: String,
    pub created: i64,
    pub expires: i64,
    pub uses_left: u32,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_by: String,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    users: Vec<User>,
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    invites: Vec<Invite>,
    /// id of the account that owns legacy device tokens and the master token
    #[serde(default)]
    legacy_owner: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Session {
    user: String,
    created: i64,
    last: i64,
}

pub struct Accounts {
    root: PathBuf,
    clock: Clock,
    env_user: String,
    env_pass: String,
    file: Mutex<File>,
    sessions: Mutex<HashMap<String, Session>>,
    /// sha256("user\0pass") -> (user id, valid until)
    basic_cache: Mutex<HashMap<String, (String, i64)>>,
    fails: Mutex<HashMap<String, VecDeque<i64>>>,
    pub audit: crate::activity::Activity,
}

#[derive(Debug, PartialEq)]
pub enum AccError {
    Invalid(String),
    Conflict(String),
    NotFound,
    Forbidden(String),
}

impl AccError {
    pub fn msg(&self) -> String {
        match self {
            AccError::Invalid(m) | AccError::Conflict(m) | AccError::Forbidden(m) => m.clone(),
            AccError::NotFound => "user not found".into(),
        }
    }
}

pub fn valid_username(u: &str) -> bool {
    (3..=32).contains(&u.len()) && u.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-'))
}

pub fn check_password_rules(p: &str) -> Result<(), AccError> {
    let n = p.chars().count();
    if !(8..=128).contains(&n) {
        return Err(AccError::Invalid("password must be 8-128 characters".into()));
    }
    Ok(())
}

pub fn hash_password(p: &str) -> String {
    use argon2::password_hash::PasswordHasher;
    let salt = random_bytes::<16>();
    argon2::Argon2::default().hash_password_with_salt(p.as_bytes(), &salt).map(|h| h.to_string()).unwrap_or_default()
}

pub fn verify_hash(p: &str, phc: &str) -> bool {
    use argon2::password_hash::PasswordVerifier;
    if phc.is_empty() {
        return false;
    }
    argon2::Argon2::default().verify_password(p.as_bytes(), phc).is_ok()
}

impl Accounts {
    /// Opens `/data/accounts.json`. `None` from `needs_migration` decides whether the caller
    /// must create the first admin.
    pub fn open(root: &Path, clock: Clock, env_user: &str, env_pass: &str) -> Accounts {
        let file: File = std::fs::read(root.join("accounts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let sessions: HashMap<String, Session> = std::fs::read(root.join("sessions.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Accounts {
            root: root.to_path_buf(),
            clock,
            env_user: env_user.trim().to_lowercase(),
            env_pass: env_pass.to_string(),
            file: Mutex::new(file),
            sessions: Mutex::new(sessions),
            basic_cache: Mutex::new(HashMap::new()),
            fails: Mutex::new(HashMap::new()),
            audit: crate::activity::Activity::named(root, "audit.jsonl"),
        }
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    pub fn exists(&self) -> bool {
        self.root.join("accounts.json").exists()
    }

    fn save(&self, f: &File) {
        if let Err(e) = write_atomic(&self.root.join("accounts.json"), &serde_json::to_vec_pretty(f).unwrap()) {
            tracing::error!("accounts.json: {e}");
        }
    }

    fn save_sessions(&self, s: &HashMap<String, Session>) {
        if let Err(e) = write_atomic(&self.root.join("sessions.json"), &serde_json::to_vec(s).unwrap()) {
            tracing::error!("sessions.json: {e}");
        }
    }

    pub fn audit(&self, kind: &str, who: &str, detail: &str) {
        self.audit.log(&crate::activity::Event { at: self.now(), kind: kind.into(), device: who.into(), group: String::new(), title: String::new(), rev: None, detail: detail.into() });
    }

    /// First start: the admin from SAVESYNC_USER (env password) becomes the legacy owner.
    pub fn bootstrap_admin(&self) -> User {
        let mut f = lock(&self.file);
        if let Some(u) = f.users.iter().find(|u| u.id == f.legacy_owner) {
            return u.clone();
        }
        let mut name = self.env_user.clone();
        if !valid_username(&name) {
            name = "admin".into();
        }
        let u = User {
            id: format!("u-{}", rand_hex8()),
            username: name,
            display: String::new(),
            role: Role::Admin,
            pw: String::new(),
            env_password: true,
            dav_sha: String::new(),
            created: self.now(),
            last_login: 0,
            disabled: false,
            quota_mb: 0,
            max_devices: 0,
        };
        f.legacy_owner = u.id.clone();
        f.users.push(u.clone());
        self.save(&f);
        u
    }

    pub fn legacy_owner(&self) -> Option<User> {
        let f = lock(&self.file);
        f.users.iter().find(|u| u.id == f.legacy_owner).cloned()
    }

    pub fn settings(&self) -> Settings {
        lock(&self.file).settings.clone()
    }

    pub fn set_settings(&self, s: Settings) {
        let mut f = lock(&self.file);
        f.settings = s;
        self.save(&f);
    }

    pub fn users(&self) -> Vec<User> {
        lock(&self.file).users.clone()
    }

    pub fn get(&self, id: &str) -> Option<User> {
        lock(&self.file).users.iter().find(|u| u.id == id).cloned()
    }

    pub fn by_name(&self, username: &str) -> Option<User> {
        let n = username.trim().to_lowercase();
        lock(&self.file).users.iter().find(|u| u.username == n).cloned()
    }

    pub fn quota_bytes(&self, u: &User) -> u64 {
        let mb = if u.quota_mb > 0 { u.quota_mb } else { lock(&self.file).settings.default_quota_mb };
        mb << 20
    }

    pub fn max_devices(&self, u: &User) -> u32 {
        if u.max_devices > 0 { u.max_devices } else { lock(&self.file).settings.default_max_devices }
    }

    /// Creates an account. `pw_hash` is computed by the caller (argon2 is slow; run it off the
    /// async threads).
    pub fn create(&self, username: &str, pw_hash: String, role: Role) -> Result<User, AccError> {
        let name = username.trim().to_lowercase();
        if !valid_username(&name) {
            return Err(AccError::Invalid("username: 3-32 characters of a-z 0-9 _ . -".into()));
        }
        let mut f = lock(&self.file);
        if f.users.iter().any(|u| u.username == name) {
            return Err(AccError::Conflict("username already taken".into()));
        }
        let u = User {
            id: format!("u-{}", rand_hex8()),
            username: name,
            display: String::new(),
            role,
            pw: pw_hash,
            env_password: false,
            dav_sha: String::new(),
            created: self.now(),
            last_login: 0,
            disabled: false,
            quota_mb: 0,
            max_devices: 0,
        };
        f.users.push(u.clone());
        self.save(&f);
        Ok(u)
    }

    /// Edits a user under the lock. The last enabled admin cannot lose admin rights or be
    /// disabled.
    pub fn update(&self, id: &str, edit: impl FnOnce(&mut User)) -> Result<User, AccError> {
        let mut f = lock(&self.file);
        let Some(n) = f.users.iter().position(|u| u.id == id) else { return Err(AccError::NotFound) };
        let mut u = f.users[n].clone();
        edit(&mut u);
        let admins_left = f.users.iter().enumerate().filter(|(i, x)| if *i == n { u.is_admin() && !u.disabled } else { x.is_admin() && !x.disabled }).count();
        if admins_left == 0 {
            return Err(AccError::Forbidden("the last admin cannot be demoted or disabled".into()));
        }
        f.users[n] = u.clone();
        self.save(&f);
        drop(f);
        if u.disabled {
            self.drop_sessions(id, None);
        }
        lock(&self.basic_cache).retain(|_, (uid, _)| uid != id);
        Ok(u)
    }

    pub fn delete(&self, id: &str) -> Result<User, AccError> {
        let mut f = lock(&self.file);
        let Some(n) = f.users.iter().position(|u| u.id == id) else { return Err(AccError::NotFound) };
        let u = f.users[n].clone();
        if u.is_admin() && f.users.iter().filter(|x| x.is_admin() && !x.disabled).count() <= 1 {
            return Err(AccError::Forbidden("the last admin cannot be deleted".into()));
        }
        f.users.remove(n);
        self.save(&f);
        drop(f);
        self.drop_sessions(id, None);
        lock(&self.basic_cache).retain(|_, (uid, _)| uid != id);
        Ok(u)
    }

    // ---------------- passwords and credentials ----------------

    /// Login password check (argon2, slow) incl. the env password of the migrated admin.
    pub fn check_password(&self, u: &User, password: &str) -> bool {
        if u.env_password && !self.env_pass.is_empty() && ct_eq(&u.username, &self.env_user) & ct_eq(password, &self.env_pass) {
            return true;
        }
        verify_hash(password, &u.pw)
    }

    /// Basic auth: WebDAV password (fast), cached login results, else argon2.
    /// Returns the user (also when disabled; the caller decides).
    pub fn basic(&self, username: &str, password: &str) -> Option<User> {
        let u = self.by_name(username)?;
        if !u.dav_sha.is_empty() && ct_eq(&u.dav_sha, &sha(password)) {
            return Some(u);
        }
        let key = sha(&format!("{}\0{}", u.username, password));
        let now = self.now();
        if let Some((id, until)) = lock(&self.basic_cache).get(&key) {
            if *until > now && *id == u.id {
                return Some(u);
            }
        }
        if self.check_password(&u, password) {
            let mut c = lock(&self.basic_cache);
            if c.len() > 10_000 {
                c.retain(|_, (_, t)| *t > now);
            }
            c.insert(key, (u.id.clone(), now + BASIC_CACHE_SECS));
            return Some(u);
        }
        None
    }

    pub fn set_password(&self, id: &str, pw_hash: String) -> Result<User, AccError> {
        self.update(id, |u| {
            u.pw = pw_hash;
            u.env_password = false;
        })
    }

    pub fn new_dav_password(&self, id: &str) -> Result<String, AccError> {
        let p = hex(&random_bytes::<12>());
        let s = sha(&p);
        self.update(id, |u| u.dav_sha = s)?;
        Ok(p)
    }

    // ---------------- sessions ----------------

    pub fn new_session(&self, user: &str) -> String {
        let token = hex(&random_bytes::<32>());
        let now = self.now();
        let mut s = lock(&self.sessions);
        s.retain(|_, v| now - v.last < SESSION_TTL);
        s.insert(sha(&token), Session { user: user.into(), created: now, last: now });
        self.save_sessions(&s);
        drop(s);
        let _ = self.update(user, |u| u.last_login = now);
        token
    }

    /// The user of a session token (sliding expiry; disabled users have no session).
    pub fn session_user(&self, token: &str) -> Option<User> {
        let k = sha(token);
        let now = self.now();
        let mut s = lock(&self.sessions);
        let v = s.get_mut(&k)?;
        if now - v.last >= SESSION_TTL {
            s.remove(&k);
            self.save_sessions(&s);
            return None;
        }
        let uid = v.user.clone();
        if now - v.last >= 3600 {
            v.last = now;
            self.save_sessions(&s);
        }
        drop(s);
        self.get(&uid).filter(|u| !u.disabled)
    }

    pub fn end_session(&self, token: &str) {
        let mut s = lock(&self.sessions);
        if s.remove(&sha(token)).is_some() {
            self.save_sessions(&s);
        }
    }

    /// Removes every session of a user except `keep` (a raw token).
    pub fn drop_sessions(&self, user: &str, keep: Option<&str>) {
        let keep = keep.map(sha);
        let mut s = lock(&self.sessions);
        let n = s.len();
        s.retain(|k, v| v.user != user || keep.as_deref() == Some(k.as_str()));
        if s.len() != n {
            self.save_sessions(&s);
        }
    }

    pub fn session_count(&self) -> usize {
        let now = self.now();
        lock(&self.sessions).values().filter(|v| now - v.last < SESSION_TTL).count()
    }

    // ---------------- rate limiting ----------------

    /// True when `key` has too many recent failures.
    pub fn limited(&self, key: &str) -> bool {
        let now = self.now();
        let mut f = lock(&self.fails);
        let Some(q) = f.get_mut(key) else { return false };
        while q.front().is_some_and(|t| now - *t >= FAIL_WINDOW) {
            q.pop_front();
        }
        q.len() >= MAX_FAILS
    }

    pub fn fail(&self, key: &str) {
        let now = self.now();
        let mut f = lock(&self.fails);
        if f.len() > 50_000 {
            f.retain(|_, q| q.back().is_some_and(|t| now - *t < FAIL_WINDOW));
        }
        f.entry(key.to_string()).or_default().push_back(now);
    }

    pub fn clear_fails(&self, key: &str) {
        lock(&self.fails).remove(key);
    }

    // ---------------- invites ----------------

    pub fn invites(&self) -> Vec<Invite> {
        let now = self.now();
        let mut f = lock(&self.file);
        let n = f.invites.len();
        f.invites.retain(|i| i.expires > now && i.uses_left > 0);
        if f.invites.len() != n {
            self.save(&f);
        }
        f.invites.clone()
    }

    pub fn create_invite(&self, uses: u32, days: u32, note: &str, by: &str) -> Invite {
        const AL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let code: String = random_bytes::<10>().iter().map(|b| AL[(*b as usize) % AL.len()] as char).collect();
        let now = self.now();
        let inv = Invite { code, created: now, expires: now + days.clamp(1, 365) as i64 * 86400, uses_left: uses.clamp(1, 1000), note: note.chars().take(100).collect(), created_by: by.into() };
        let mut f = lock(&self.file);
        f.invites.push(inv.clone());
        self.save(&f);
        inv
    }

    pub fn delete_invite(&self, code: &str) -> bool {
        let mut f = lock(&self.file);
        let n = f.invites.len();
        f.invites.retain(|i| !ct_eq(&i.code, code));
        let hit = f.invites.len() != n;
        if hit {
            self.save(&f);
        }
        hit
    }

    /// Uses one invite if valid.
    pub fn take_invite(&self, code: &str) -> bool {
        let now = self.now();
        let code = code.trim().to_uppercase();
        let mut f = lock(&self.file);
        let Some(i) = f.invites.iter_mut().find(|i| ct_eq(&i.code, &code) && i.expires > now && i.uses_left > 0) else { return false };
        i.uses_left -= 1;
        self.save(&f);
        true
    }
}
