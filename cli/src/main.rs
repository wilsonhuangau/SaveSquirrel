//! savesync-cli: the sync core on a desktop. Saves are folders `<saves>/<uid>/<title>/`.

mod abi;
mod selftest;

use abi::{Abi, Commit};
use serde_json::{json, Value};
use std::process::exit;

const USAGE: &str = "savesync-cli [options] <command>

options:
  --work DIR        work dir (state.json, cache, backups)       default ./work   (env SAVESYNC_WORK)
  --saves DIR       folder saves <saves>/<uid>/<title>/         default ./saves  (env SAVESYNC_SAVES)
  --config FILE     config.ini                                  default <work>/config.ini
  --nickname NAME   nickname of the user                        default player
  --name TEXT       game name shown in prompts
  --yes             apply the decision (first button); or --choice <button id>

commands:
  refresh                      register + refresh heads
  launch <uid> <title>         decision for a game launch (prints it; --yes applies)
  exit <uid> <title>           decision for a game exit
  prefetch                     download newer heads into the cache
  command \"<line>\"             overlay command (sync | history u t | restore u t rev | ...)
  status                       status.json
  selftest <server> <token>    end-to-end scenarios with 3 simulated consoles";

struct Opts {
    work: String,
    saves: String,
    config: String,
    nickname: String,
    name: String,
    choice: Option<String>,
    yes: bool,
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts {
        work: std::env::var("SAVESYNC_WORK").unwrap_or_else(|_| "work".into()),
        saves: std::env::var("SAVESYNC_SAVES").unwrap_or_else(|_| "saves".into()),
        config: String::new(),
        nickname: "player".into(),
        name: String::new(),
        choice: None,
        yes: false,
    };
    let mut rest = Vec::new();
    while !args.is_empty() {
        let a = args.remove(0);
        let val = |args: &mut Vec<String>| {
            if args.is_empty() {
                eprintln!("{a} needs a value\n{USAGE}");
                exit(2)
            }
            args.remove(0)
        };
        match a.as_str() {
            "--work" => o.work = val(&mut args),
            "--saves" => o.saves = val(&mut args),
            "--config" => o.config = val(&mut args),
            "--nickname" => o.nickname = val(&mut args),
            "--name" => o.name = val(&mut args),
            "--choice" => o.choice = Some(val(&mut args)),
            "--yes" | "-y" => o.yes = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            _ => rest.push(a),
        }
    }
    if o.config.is_empty() {
        o.config = format!("{}/config.ini", o.work);
    }
    let cmd = rest.first().cloned().unwrap_or_default();
    if cmd == "selftest" {
        if rest.len() != 3 {
            eprintln!("{USAGE}");
            exit(2);
        }
        exit(selftest::run(&rest[1], &rest[2]));
    }
    let abi = match Abi::open(&o.work, &o.config) {
        Some(a) => a,
        None => {
            eprintln!("cannot open work dir {}", o.work);
            exit(1)
        }
    };
    let code = match (cmd.as_str(), rest.len()) {
        ("refresh", 1) => {
            register_all(&abi, &o);
            show(&abi.refresh())
        }
        ("status", 1) => show(&abi.status()),
        ("prefetch", 1) => show(&abi.prefetch()),
        ("command", 2) => {
            register_all(&abi, &o);
            let r = abi.command(&rest[1]);
            let code = show(&r);
            if let Some(f) = r.get("followup") {
                let (uid, title) = (f["uid"].as_str().unwrap_or(""), f["title"].as_str().unwrap_or(""));
                let save = save_json(&o, uid, title, f.get("rev").and_then(|r| r.as_u64()));
                let res = match f["op"].as_str() {
                    Some("apply_update") => abi.apply_update(&save, Commit::Ok),
                    Some("upload") => abi.upload(&save, "", f["force"].as_bool().unwrap_or(false)),
                    _ => json!({"ok": false}),
                };
                show(&res)
            } else {
                code
            }
        }
        ("launch", 3) | ("exit", 3) => {
            let (uid, title) = (&rest[1], &rest[2]);
            let _ = std::fs::create_dir_all(format!("{}/{uid}/{title}", o.saves));
            register_all(&abi, &o);
            let save = save_json(&o, uid, title, None);
            let d = if cmd == "launch" { abi.check_launch(&save) } else { abi.check_exit(&save) };
            let mut code = show(&d);
            let id = o.choice.clone().or_else(|| {
                if o.yes {
                    d["prompt"]["buttons"][0]["id"].as_str().map(String::from).or_else(|| d["auto"].as_bool().filter(|a| *a).map(|_| default_op(&d)))
                } else {
                    None
                }
            });
            if let Some(id) = id {
                code |= apply_choice(&abi, &o, &save, uid, title, &id);
            }
            code
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    exit(code);
}

fn default_op(d: &Value) -> String {
    match d["action"].as_str() {
        Some("update") => "update",
        Some("upload") => "upload",
        _ => "skip",
    }
    .to_string()
}

fn register_all(abi: &Abi, o: &Opts) {
    let mut users = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&o.saves) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                users.push(json!({"uid": e.file_name().to_string_lossy(), "nickname": o.nickname}));
            }
        }
    }
    if !users.is_empty() {
        abi.register(&Value::Array(users).to_string());
    }
}

fn save_json(o: &Opts, uid: &str, title: &str, rev: Option<u64>) -> String {
    let mut v = json!({"uid": uid, "title": title, "title_name": o.name, "nickname": o.nickname,
                       "root": format!("{}/{uid}/{title}", o.saves)});
    if let Some(r) = rev {
        v["rev"] = json!(r);
    }
    v.to_string()
}

/// What the Switch shell does for each button id.
fn apply_choice(abi: &Abi, o: &Opts, save: &str, uid: &str, title: &str, id: &str) -> i32 {
    let r = match id {
        "update" => abi.apply_update(save, Commit::Ok),
        "keep_local" => abi.command(&format!("keep_local {uid} {title}")),
        "upload" => abi.upload(save, "", false),
        "force_upload" => abi.upload(save, "", true),
        "always_upload" => {
            abi.set_policy(uid, title, "ask", "always");
            abi.upload(save, "", false)
        }
        _ => json!({"ok": true, "result": "nothing to do"}),
    };
    let _ = o;
    show(&r)
}

fn show(v: &Value) -> i32 {
    println!("{}", serde_json::to_string_pretty(v).unwrap());
    if v["ok"] == false || v["action"] == "error" {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(saves: &str) -> Opts {
        Opts { work: String::new(), saves: saves.into(), config: String::new(), nickname: "nick".into(), name: "Game".into(), choice: None, yes: false }
    }

    #[test]
    fn save_json_points_into_uid_title_folder() {
        let v: Value = serde_json::from_str(&save_json(&opts("/s"), "u1", "0100000000001234", Some(3))).unwrap();
        assert_eq!(v["root"], "/s/u1/0100000000001234");
        assert_eq!(v["rev"], 3);
        assert_eq!(v["nickname"], "nick");
    }

    #[test]
    fn default_ops_follow_the_decision() {
        assert_eq!(default_op(&json!({"action": "update"})), "update");
        assert_eq!(default_op(&json!({"action": "upload"})), "upload");
        assert_eq!(default_op(&json!({"action": "none"})), "skip");
    }

    #[test]
    fn offline_core_never_touches_the_save() {
        let d = std::env::temp_dir().join(format!("savesync-cli-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let root = d.join("saves/u1/0100000000001234");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.sav"), b"data").unwrap();
        let work = d.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("config.ini"), "server=http://127.0.0.1:1\ntoken=x\ndevice=t\n").unwrap();
        let abi = Abi::open(work.to_str().unwrap(), work.join("config.ini").to_str().unwrap()).unwrap();
        let o = opts(d.join("saves").to_str().unwrap());
        let r = abi.check_launch(&save_json(&o, "u1", "0100000000001234", None));
        assert_eq!(r["action"], "offline");
        assert_eq!(std::fs::read(root.join("a.sav")).unwrap(), b"data");
        let r = abi.apply_update(&save_json(&o, "u1", "0100000000001234", None), Commit::Ok);
        assert_eq!(r["ok"], false);
        assert_eq!(std::fs::read(root.join("a.sav")).unwrap(), b"data");
        let _ = std::fs::remove_dir_all(&d);
    }
}
