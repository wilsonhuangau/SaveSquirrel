//! Overlay command lines (`sync`, `history u t`, `restore u t rev`, ...).

use crate::util::{bad, valid_slug, valid_title, Result};
use alloc::string::{String, ToString};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Sync,
    Pause,
    Resume,
    History { uid: String, title: String },
    Restore { uid: String, title: String, rev: u64 },
    Rollback { uid: String, title: String, rev: u64 },
    KeepLocal { uid: String, title: String },
    UseServer { uid: String, title: String },
    Upload { uid: String, title: String, force: bool },
    Download { uid: String, title: String },
    Policy { uid: String, title: String, down: String, up: String },
    Lease { uid: String, title: String, acquire: bool },
    Pair { server: String, code: String },
    Config { key: String, value: String },
    DeviceDefault(String),
    Test,
    Unpair,
    PlayBegin { uid: String, title: String, start: i64 },
    PlayUid(String),
    PlayTick { secs: i64, now: i64 },
    PlayEnd { now: i64 },
    PlaySync,
}

fn pol(s: &str) -> Result<String> {
    match s {
        "ask" | "always" | "never" => Ok(s.to_string()),
        _ => bad("policy must be ask|always|never"),
    }
}

pub fn parse(line: &str) -> Result<Command> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("config ") {
        let rest = rest.trim_start();
        let (k, v) = rest.split_once(' ').unwrap_or((rest, ""));
        if k.is_empty() {
            return bad("config needs a key");
        }
        return Ok(Command::Config { key: k.to_string(), value: v.trim().to_string() });
    }
    if let Some(rest) = line.strip_prefix("device_default ") {
        return Ok(Command::DeviceDefault(rest.trim().to_string()));
    }
    let t: alloc::vec::Vec<&str> = line.split_whitespace().collect();
    let Some(&verb) = t.first() else { return bad("empty command") };
    let ut = |n: usize| -> Result<(String, String)> {
        if t.len() != n {
            return bad("wrong number of arguments");
        }
        if !valid_slug(t[1]) || !valid_title(t[2]) {
            return bad("bad uid or title");
        }
        Ok((t[1].to_string(), t[2].to_string()))
    };
    let rev = |i: usize| -> Result<u64> { t[i].parse::<u64>().or_else(|_| bad("bad revision")) };
    Ok(match verb {
        "sync" if t.len() == 1 => Command::Sync,
        "test" if t.len() == 1 => Command::Test,
        "unpair" if t.len() == 1 => Command::Unpair,
        "pair" if t.len() == 3 => Command::Pair { server: t[1].to_string(), code: t[2].to_string() },
        "pause" if t.len() == 1 => Command::Pause,
        // play_begin <uid|-> <title> <start>
        "play_begin" if t.len() == 4 => {
            let uid = if t[1] == "-" { String::new() } else { t[1].to_string() };
            if !(uid.is_empty() || valid_slug(&uid)) || !valid_title(t[2]) {
                return bad("bad uid or title");
            }
            Command::PlayBegin { uid, title: t[2].to_string(), start: t[3].parse().or_else(|_| bad("bad start"))? }
        }
        "play_uid" if t.len() == 2 => Command::PlayUid(t[1].to_string()),
        "play_tick" if t.len() == 3 => Command::PlayTick { secs: t[1].parse().or_else(|_| bad("bad secs"))?, now: t[2].parse().or_else(|_| bad("bad time"))? },
        "play_end" if t.len() == 2 => Command::PlayEnd { now: t[1].parse().or_else(|_| bad("bad time"))? },
        "play_sync" if t.len() == 1 => Command::PlaySync,
        "resume" if t.len() == 1 => Command::Resume,
        "history" => {
            let (uid, title) = ut(3)?;
            Command::History { uid, title }
        }
        "restore" => {
            let (uid, title) = ut(4)?;
            Command::Restore { uid, title, rev: rev(3)? }
        }
        "rollback" => {
            let (uid, title) = ut(4)?;
            Command::Rollback { uid, title, rev: rev(3)? }
        }
        "keep_local" => {
            let (uid, title) = ut(3)?;
            Command::KeepLocal { uid, title }
        }
        "use_server" => {
            let (uid, title) = ut(3)?;
            Command::UseServer { uid, title }
        }
        "download" => {
            let (uid, title) = ut(3)?;
            Command::Download { uid, title }
        }
        "upload" | "upload_force" => {
            let (uid, title) = ut(3)?;
            Command::Upload { uid, title, force: verb == "upload_force" }
        }
        "lease" | "unlease" => {
            let (uid, title) = ut(3)?;
            Command::Lease { uid, title, acquire: verb == "lease" }
        }
        "policy" => {
            let (uid, title) = ut(5)?;
            Command::Policy { uid, title, down: pol(t[3])?, up: pol(t[4])? }
        }
        _ => return bad("unknown command"),
    })
}
