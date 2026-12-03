//! Decision engine: pure functions of (local content, client state, remote head) plus the
//! ready-to-display Chinese prompts (DESIGN section 4).

use crate::state::{SaveState, ST_BLOCKED};
use crate::util::{ji64, jstr, ju64, relative_zh, time_from_json};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lease {
    pub device: String,
    pub until: i64,
}

/// The server's head of one (profile, title).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Head {
    pub profile: String,
    pub profile_name: String,
    pub title: String,
    pub title_name: String,
    pub rev: u64,
    pub content: String,
    pub zip_sha: String,
    pub size: u64,
    pub saved_at: i64,
    pub device: String,
    pub revisions: u64,
    pub lease: Option<Lease>,
}

impl Head {
    pub fn from_json(v: &Value) -> Head {
        let lease = match v.get("lease") {
            Some(Value::Object(o)) => {
                let l = Value::Object(o.clone());
                let device = jstr(&l, "device");
                let until = ["until", "expires", "expires_at", "expire_at"]
                    .iter()
                    .filter_map(|k| l.get(*k))
                    .map(time_from_json)
                    .find(|t| *t > 0)
                    .unwrap_or(0);
                if device.is_empty() {
                    None
                } else {
                    Some(Lease { device, until })
                }
            }
            Some(Value::String(s)) if !s.is_empty() => Some(Lease { device: s.clone(), until: 0 }),
            _ => None,
        };
        Head {
            profile: jstr(v, "profile"),
            profile_name: jstr(v, "profile_name"),
            title: jstr(v, "title"),
            title_name: jstr(v, "title_name"),
            rev: ju64(v, "rev"),
            content: jstr(v, "content"),
            zip_sha: jstr(v, "zip_sha"),
            size: ju64(v, "size"),
            saved_at: v.get("saved_at").map(time_from_json).unwrap_or(0),
            device: jstr(v, "device"),
            revisions: ju64(v, "revisions").max(ji64(v, "revisions") as u64),
            lease,
        }
    }

    /// Leased by a device other than `me` and the lease has not expired (until == 0: unknown).
    pub fn locked_for(&self, me: &str, now: i64) -> bool {
        match &self.lease {
            Some(l) => l.device != me && (l.until == 0 || l.until > now),
            None => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Update,
    Upload,
    Conflict,
    Locked,
    Blocked,
}

impl Action {
    pub fn as_str(&self) -> &'static str {
        match self {
            Action::None => "none",
            Action::Update => "update",
            Action::Upload => "upload",
            Action::Conflict => "conflict",
            Action::Locked => "locked",
            Action::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub id: &'static str,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub title: String,
    pub body: String,
    pub buttons: Vec<Button>,
    /// Button chosen when the popup times out (30 s) or is dismissed.
    pub default_id: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    /// Policy `always`: do it without showing the prompt.
    pub auto: bool,
    pub reason: &'static str,
    /// First contact with identical content: record the server head as the base silently.
    pub adopt: bool,
    pub first_contact: bool,
    pub local_changed: bool,
    pub remote_changed: bool,
    pub prompt: Option<Prompt>,
}

pub struct Facts<'a> {
    pub now: i64,
    pub enabled: bool,
    pub device: &'a str,
    pub title_name: &'a str,
    /// Content hash of the local save right now.
    pub local: &'a str,
    /// Content hash of an empty save.
    pub empty: &'a str,
    pub state: Option<&'a SaveState>,
    pub remote: Option<&'a Head>,
}

pub fn never_synced(st: Option<&SaveState>) -> bool {
    match st {
        None => true,
        Some(s) => s.last_sync == 0 && s.base_rev == 0 && s.base_content.is_empty(),
    }
}

pub fn local_changed(local: &str, st: Option<&SaveState>, empty: &str) -> bool {
    let base = match st {
        Some(s) if !never_synced(Some(s)) => s.local_content.as_str(),
        _ => empty,
    };
    local != base
}

pub fn remote_changed(remote: Option<&Head>, st: Option<&SaveState>) -> bool {
    match (remote, st) {
        (Some(h), Some(s)) if !never_synced(Some(s)) => h.rev != s.base_rev && h.content != s.base_content,
        (Some(_), _) => true,
        _ => false,
    }
}

fn mk(action: Action, reason: &'static str, _f: &Facts, lc: bool, rc: bool, first: bool) -> Decision {
    Decision { action, auto: false, reason, adopt: false, first_contact: first, local_changed: lc, remote_changed: rc, prompt: None }
}

fn name_of<'a>(f: &Facts<'a>) -> &'a str {
    if f.title_name.is_empty() {
        "未知游戏"
    } else {
        f.title_name
    }
}

fn blocked(st: Option<&SaveState>) -> bool {
    st.map(|s| s.status == ST_BLOCKED).unwrap_or(false)
}

fn policy(st: Option<&SaveState>, down: bool) -> &str {
    match st {
        Some(s) => {
            if down {
                s.policy_down.as_str()
            } else {
                s.policy_up.as_str()
            }
        }
        None => "ask",
    }
}

fn remote_line(h: &Head, now: i64) -> String {
    let dev = if h.device.is_empty() { "其他设备" } else { h.device.as_str() };
    format!("来自 {dev}，{}", relative_zh(now, h.saved_at))
}

pub fn decide_launch(f: &Facts) -> Decision {
    let first = never_synced(f.state) && f.remote.is_some();
    let lc = if first { f.local != f.empty } else { local_changed(f.local, f.state, f.empty) };
    let rc = remote_changed(f.remote, f.state);
    if !f.enabled {
        return mk(Action::None, "disabled", f, lc, rc, first);
    }
    let Some(h) = f.remote else { return mk(Action::None, "no remote save", f, lc, rc, first) };
    let name = name_of(f);

    if blocked(f.state) {
        let mut d = mk(Action::Update, "blocked", f, lc, rc, first);
        d.prompt = Some(update_prompt(f, h, name, true, false));
        return gate_launch(d, f, h);
    }
    if first && f.local == h.content {
        let mut d = mk(Action::None, "identical, adopted", f, false, false, true);
        d.adopt = true;
        return d;
    }
    let (action, empty_local) = if first {
        if f.local == f.empty {
            (Action::Update, true)
        } else {
            (Action::Conflict, false)
        }
    } else if !lc && rc {
        (Action::Update, false)
    } else if lc && rc {
        (Action::Conflict, false)
    } else {
        return mk(Action::None, if lc { "local changed, nothing newer in cloud" } else { "in sync" }, f, lc, rc, first);
    };
    let mut d = mk(action, if action == Action::Update { "cloud is newer" } else { "both changed" }, f, lc, rc, first);
    d.prompt = Some(match action {
        Action::Update => update_prompt(f, h, name, false, empty_local),
        _ => conflict_prompt(f, h, name),
    });
    gate_launch(d, f, h)
}

fn gate_launch(mut d: Decision, f: &Facts, h: &Head) -> Decision {
    if h.locked_for(f.device, f.now) {
        d.action = Action::Locked;
        d.reason = "cloud save is in use on another device";
        let who = h.lease.as_ref().map(|l| l.device.as_str()).unwrap_or("其他设备");
        d.prompt = Some(Prompt {
            title: "云端存档正在使用".to_string(),
            body: format!("{}\n{who} 正在玩这个游戏，暂时不能更新", name_of(f)),
            buttons: vec![Button { id: "ok", label: "知道了".to_string() }],
            default_id: "ok",
        });
        return d;
    }
    match (d.action, policy(f.state, true)) {
        (Action::Update, "always") => {
            d.auto = true;
            d.prompt = None;
        }
        (Action::Update | Action::Conflict, "never") => {
            d.action = Action::None;
            d.reason = "download policy: never";
            d.prompt = None;
        }
        _ => {}
    }
    d
}

fn update_prompt(f: &Facts, h: &Head, name: &str, blocked: bool, empty_local: bool) -> Prompt {
    let _ = empty_local;
    let (title, body) = if blocked {
        ("本机存档异常".to_string(), format!("{name}\n上次写入存档失败，需要用云端存档恢复\n{}", remote_line(h, f.now)))
    } else {
        ("云端有新存档".to_string(), format!("{name}\n{}", remote_line(h, f.now)))
    };
    Prompt {
        title,
        body,
        buttons: vec![
            Button { id: "update", label: "更新并重启游戏".to_string() },
            Button { id: "keep_local", label: "使用本机存档".to_string() },
        ],
        default_id: "keep_local",
    }
}

fn conflict_prompt(f: &Facts, h: &Head, name: &str) -> Prompt {
    Prompt {
        title: "存档冲突".to_string(),
        body: format!("{name}\n本机和云端的存档都有改动\n云端：{}", remote_line(h, f.now)),
        buttons: vec![
            Button { id: "update", label: "使用云端存档（本机存档会备份）".to_string() },
            Button { id: "keep_local", label: "使用本机存档".to_string() },
        ],
        default_id: "keep_local",
    }
}

pub fn decide_exit(f: &Facts) -> Decision {
    let first = never_synced(f.state) && f.remote.is_some();
    let lc = if first { f.local != f.empty } else { local_changed(f.local, f.state, f.empty) };
    let rc = remote_changed(f.remote, f.state);
    if !f.enabled {
        return mk(Action::None, "disabled", f, lc, rc, first);
    }
    if blocked(f.state) {
        return mk(Action::Blocked, "save is blocked until a successful download", f, lc, rc, first);
    }
    let name = name_of(f);
    if first {
        let h = f.remote.unwrap();
        if f.local == h.content {
            let mut d = mk(Action::None, "identical, adopted", f, false, false, true);
            d.adopt = true;
            return d;
        }
        if f.local == f.empty {
            return mk(Action::None, "local save empty, cloud has one", f, false, true, true);
        }
    }
    let action = if lc && !rc {
        Action::Upload
    } else if lc && rc {
        Action::Conflict
    } else {
        return mk(Action::None, if rc { "cloud is newer" } else { "in sync" }, f, lc, rc, first);
    };
    let mut d = mk(action, if action == Action::Upload { "local changed" } else { "both changed" }, f, lc, rc, first);
    d.prompt = Some(match (action, f.remote) {
        (Action::Conflict, Some(h)) => {
            let dev = if h.device.is_empty() { "其他设备" } else { h.device.as_str() };
            Prompt {
                title: format!("云端存档已被 {dev} 更新"),
                body: format!("{name}\n本机存档也有改动，上传会覆盖云端（云端旧版本仍保留在历史中）"),
                buttons: vec![
                    Button { id: "force_upload", label: "覆盖云端".to_string() },
                    Button { id: "skip", label: "不上传".to_string() },
                ],
                default_id: "skip",
            }
        }
        _ => Prompt {
            title: "上传存档到云端？".to_string(),
            body: name.to_string(),
            buttons: vec![
                Button { id: "upload", label: "上传".to_string() },
                Button { id: "skip", label: "不上传".to_string() },
                Button { id: "always_upload", label: "总是上传此游戏".to_string() },
            ],
            default_id: "skip",
        },
    });
    if let Some(h) = f.remote {
        if h.locked_for(f.device, f.now) {
            d.action = Action::Locked;
            d.reason = "cloud save is in use on another device";
            d.prompt = None;
            return d;
        }
    }
    match (d.action, policy(f.state, false)) {
        (Action::Upload, "always") => {
            d.auto = true;
            d.prompt = None;
        }
        (Action::Upload | Action::Conflict, "never") => {
            d.action = Action::None;
            d.reason = "upload policy: never";
            d.prompt = None;
        }
        _ => {}
    }
    d
}

impl Decision {
    pub fn to_json(&self, remote: Option<&Head>) -> Value {
        let prompt = self.prompt.as_ref().map(|p| {
            json!({
                "title": p.title,
                "body": p.body,
                "buttons": p.buttons.iter().map(|b| json!({"id": b.id, "label": b.label})).collect::<Vec<_>>(),
                "default": p.default_id,
                "timeout_s": 30,
            })
        });
        json!({
            "action": self.action.as_str(),
            "auto": self.auto,
            "reason": self.reason,
            "adopted": self.adopt,
            "first_contact": self.first_contact,
            "local_changed": self.local_changed,
            "remote_changed": self.remote_changed,
            "remote": remote.map(|h| json!({
                "rev": h.rev, "device": h.device, "saved_at": h.saved_at, "content": h.content,
            })),
            "prompt": prompt,
        })
    }
}
