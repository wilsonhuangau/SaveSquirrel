//! `selftest <server> <token>`: all end-to-end scenarios of DESIGN section 5 "Core" with three
//! simulated consoles (different uids, moved into one group) against a running server.

use crate::abi::{Abi, Commit};
use savesync_core::hash::hash_dir;
use savesync_core::http::{Body, Client, Sink};
use savesync_core::meta::SaveMeta;
use savesync_core::util::{b64_encode, hex, unhex, url_escape};
use savesync_core::zip::{write_zip_from_dir, zip_content_hash};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;

const NICK: &str = "selftest";
const NAME: &str = "SaveSync Selftest Game";

struct T {
    pass: u32,
    fail: u32,
}

impl T {
    fn check(&mut self, name: &str, cond: bool, detail: impl FnOnce() -> String) {
        if cond {
            self.pass += 1;
            println!("  PASS  {name}");
        } else {
            self.fail += 1;
            println!("  FAIL  {name}\n        {}", detail());
        }
    }
    fn section(&self, s: &str) {
        println!("\n== {s}");
    }
}

fn urandom(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    b
}

struct Sim {
    device: String,
    uid: String,
    work: String,
    saves: String,
    abi: Abi,
}

impl Sim {
    fn new(base: &str, device: &str, server: &str, token: &str) -> Sim {
        let uid = hex(&urandom(16));
        let work = format!("{base}/{device}/work");
        let saves = format!("{base}/{device}/saves");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&saves).unwrap();
        fs::write(format!("{work}/config.ini"), format!("server={server}\ntoken={token}\ndevice={device}\nrelaunch=1\n")).unwrap();
        let abi = Abi::open(&work, &format!("{work}/config.ini")).expect("open core");
        let s = Sim { device: device.to_string(), uid, work, saves, abi };
        let r = s.abi.register(&json!([{"uid": s.uid, "nickname": NICK}]).to_string());
        assert_eq!(r["ok"], true, "register failed: {r}");
        s
    }
    fn root(&self, title: &str) -> String {
        format!("{}/{}/{title}", self.saves, self.uid)
    }
    fn sj(&self, title: &str) -> String {
        json!({"uid": self.uid, "title": title, "title_name": NAME, "nickname": NICK, "root": self.root(title)}).to_string()
    }
    fn sj_noroot(&self, title: &str) -> String {
        json!({"uid": self.uid, "title": title, "title_name": NAME, "nickname": NICK}).to_string()
    }
    fn sj_rev(&self, title: &str, rev: u64) -> String {
        let mut v: Value = serde_json::from_str(&self.sj(title)).unwrap();
        v["rev"] = json!(rev);
        v.to_string()
    }
    fn ensure(&self, title: &str) {
        fs::create_dir_all(self.root(title)).unwrap();
    }
    fn write(&self, title: &str, rel: &str, data: &[u8]) {
        let p = format!("{}/{rel}", self.root(title));
        fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    fn read(&self, title: &str, rel: &str) -> String {
        fs::read_to_string(format!("{}/{rel}", self.root(title))).unwrap_or_default()
    }
    fn hash(&self, title: &str) -> String {
        hash_dir(&self.root(title)).unwrap()
    }
    /// Launch decision. The simulated play session ends right away (lease released), like a
    /// game that is closed again before anybody else syncs; the lease scenario uses explicit commands.
    fn launch(&self, title: &str) -> Value {
        let d = self.abi.check_launch(&self.sj(title));
        self.release(title);
        d
    }
    fn release(&self, title: &str) {
        self.abi.command(&format!("unlease {} {title}", self.uid));
    }
    fn exit(&self, title: &str) -> Value {
        self.abi.check_exit(&self.sj(title))
    }
    fn apply(&self, title: &str, mode: Commit) -> Value {
        let r = self.abi.apply_update(&self.sj(title), mode);
        self.release(title);
        r
    }
    fn upload(&self, title: &str, force: bool) -> Value {
        self.abi.upload(&self.sj(title), "", force)
    }
    fn entry(&self, title: &str) -> Value {
        let st = self.abi.status();
        st["saves"].as_array().and_then(|a| a.iter().find(|s| s["title"] == title && s["uid"] == self.uid.as_str()).cloned()).unwrap_or(Value::Null)
    }
    fn status_of(&self, title: &str) -> String {
        self.entry(title)["status"].as_str().unwrap_or("?").to_string()
    }
    fn cmd(&self, line: &str) -> Value {
        self.abi.command(line)
    }
    fn backups(&self, title: &str) -> Vec<String> {
        let d = format!("{}/backups/{}_{title}", self.work, self.uid);
        let mut v: Vec<String> = fs::read_dir(d).map(|r| r.flatten().map(|e| e.path().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        v.sort();
        v
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn btn_labels(d: &Value) -> Vec<String> {
    d["prompt"]["buttons"].as_array().map(|a| a.iter().map(|b| s(b, "label")).collect()).unwrap_or_default()
}

fn pairing(t: &mut T, server: &str, master: &str, base: &str, user: &str, pass: &str) {
    let work = format!("{base}/sim-p/work");
    let saves = format!("{base}/sim-p/saves");
    fs::create_dir_all(&work).unwrap();
    let cfg = format!("{work}/config.ini");
    let abi = Abi::open(&work, &cfg).expect("open unconfigured core");
    let st = abi.status();
    t.check("no config.ini: opens unconfigured", st["configured"] == false && st["config"]["token_set"] == false && !std::path::Path::new(&cfg).exists(), || st.to_string());
    let uid = hex(&urandom(16));
    let ptitle = format!("01{}", hex(&urandom(7)));
    let root = format!("{saves}/{uid}/{ptitle}");
    fs::create_dir_all(&root).unwrap();
    fs::write(format!("{root}/p.sav"), b"paired data").unwrap();
    let sj = json!({"uid": uid, "title": ptitle, "title_name": NAME, "nickname": NICK, "root": root}).to_string();
    let r = abi.register(&json!([{"uid": uid, "nickname": NICK}]).to_string());
    t.check("register while unconfigured: unconfigured", r["ok"] == false && r["result"] == "unconfigured", || r.to_string());
    let d = abi.check_launch(&sj);
    t.check("decision: not configured", d["action"] == "none" && d["reason"] == "not configured", || d.to_string());
    let r = abi.refresh();
    t.check("refresh while unconfigured does not touch the network", r["result"] == "unconfigured", || r.to_string());
    let pdev = format!("selftest-pair-{}", hex(&urandom(3)));
    abi.command(&format!("device_default {pdev}"));
    let auth = format!("Basic {}", b64_encode(format!("{user}:{pass}").as_bytes()));
    let cl = Client::new(server, "", "").unwrap();
    let r = cl.request("POST", "/api/v2/pair/start", &[("Authorization", auth.clone())], Body::Bytes(b""), Sink::Mem);
    let code = match &r {
        Ok(x) if x.ok() => x.json().ok().map(|v| v["code"].as_str().unwrap_or("").to_string()).unwrap_or_default(),
        _ => String::new(),
    };
    t.check("pair/start (Basic) returns a 6-digit code", code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()), || format!("{:?}", r.map(|x| (x.status, x.text()))));
    let r = abi.command(&format!("pair {server} 000000"));
    t.check("wrong code: error state with message", r["ok"] == false && abi.status()["pair"]["state"] == "error" && abi.status()["configured"] == false, || abi.status().to_string());
    let r = abi.command(&format!("pair {server} {code}"));
    t.check("pair succeeds", r["ok"] == true && r["result"] == "paired", || r.to_string());
    let st = abi.status();
    t.check("configured with the default device name, token not exposed", st["configured"] == true && st["pair"]["state"] == "ok" && st["config"]["token_set"] == true && st["config"]["device"] == pdev.as_str() && !st.to_string().contains("\"token\":"), || st.to_string());
    let ini = fs::read_to_string(&cfg).unwrap_or_default();
    let dev_token = ini.lines().find_map(|l| l.strip_prefix("token=")).unwrap_or("").to_string();
    t.check("config.ini written with a device token (not the master token)", !dev_token.is_empty() && dev_token != master && ini.contains(&format!("server={server}")), || ini.clone());
    let r = abi.command("sync");
    t.check("sync works with the device token", r["ok"] == true && abi.status()["online"] == true, || r.to_string());
    let r = abi.command("test");
    t.check("test: ok with latency", r["ok"] == true && abi.status()["test"]["state"] == "ok" && abi.status()["test"]["latency_ms"].is_number(), || abi.status()["test"].to_string());
    abi.register(&json!([{"uid": uid, "nickname": NICK}]).to_string());
    let d = abi.check_exit(&sj);
    t.check("decisions work after pairing", d["action"] == "upload", || d.to_string());
    let r = abi.upload(&sj, "", false);
    t.check("upload with the device token", r["ok"] == true && r["result"] == "uploaded", || r.to_string());
    let r = abi.command("config idle_interval 900");
    t.check("config idle_interval 900", r["ok"] == true && abi.status()["config"]["idle_interval"] == 900 && fs::read_to_string(&cfg).unwrap_or_default().contains("idle_interval=900"), || r.to_string());
    t.check("config idle_interval out of range rejected", abi.command("config idle_interval 5")["ok"] == false && abi.status()["config"]["idle_interval"] == 900, String::new);
    let r = abi.command("config device Switch OLED 2");
    t.check("config device (with spaces) is reflected", r["ok"] == true && abi.status()["config"]["device"] == "Switch OLED 2", || r.to_string());
    t.check("config device with '/' rejected", abi.command("config device a/b")["ok"] == false, String::new);
    abi.command("config relaunch 0");
    abi.command("config enabled 0");
    let st = abi.status();
    t.check("relaunch/enabled reflected", st["config"]["relaunch"] == false && st["config"]["enabled"] == false, || st.to_string());
    abi.command("config enabled 1");
    abi.command(&format!("config device {pdev}"));
    // revoke the device (Basic)
    let r = cl.request("DELETE", &format!("/api/v2/devices/{}", url_escape(&pdev)), &[("Authorization", auth)], Body::None, Sink::Mem);
    t.check("DELETE /devices/{device} (Basic) revokes", matches!(&r, Ok(x) if x.ok()), || format!("{:?}", r.map(|x| (x.status, x.text()))));
    let r = abi.command("test");
    let st = abi.status();
    t.check("revoked token: test fails and auth_error is set", r["ok"] == false && st["auth_error"] == true && st["test"]["state"] == "error", || st.to_string());
    let r = abi.refresh();
    t.check("refresh also reports the failure", r["ok"] == false && abi.status()["auth_error"] == true, || r.to_string());
    let r = abi.command("unpair");
    let st = abi.status();
    t.check("unpair: unconfigured again, server kept, auth_error cleared", r["ok"] == true && st["configured"] == false && st["config"]["token_set"] == false && st["config"]["server"] == server && st["auth_error"] == false, || st.to_string());
    t.check("config.ini has no token any more", !fs::read_to_string(&cfg).unwrap_or_default().lines().any(|l| l.starts_with("token=") && l.len() > 6), String::new);
    let r = abi.command("config server http://127.0.0.1:9");
    t.check("config server changes the server", r["ok"] == true && abi.status()["config"]["server"] == "http://127.0.0.1:9", || r.to_string());
}


/// DESIGN 9.5: play sessions, system totals, icons, pair_code in config.ini.
fn playtime(t: &mut T, server: &str, a: &Sim, title: &str, base: &str, user: &str, pass: &str) {
    let auth = format!("Basic {}", b64_encode(format!("{user}:{pass}").as_bytes()));
    let web = Client::new(server, "", "").unwrap();
    let get = |path: &str| -> Value {
        web.request("GET", path, &[("Authorization", auth.clone())], Body::None, Sink::Mem).ok().and_then(|r| r.json().ok()).unwrap_or(Value::Null)
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let start = now - 900;
    t.check("play_begin (user unknown yet)", a.cmd(&format!("play_begin - {title} {start}"))["ok"] == true, String::new);
    a.cmd(&format!("play_uid {}", a.uid));
    for i in 1..=6 {
        a.cmd(&format!("play_tick 120 {}", start + i * 120));
    }
    let r = a.cmd(&format!("play_end {}", start + 730));
    t.check("play_end queues and uploads the session", r["queued"] == true && r["upload"]["sent"] == 1, || r.to_string());
    t.check("queue empty after upload", a.abi.status()["play"]["queued"] == 0, || a.abi.status()["play"].to_string());
    let ls = get(&format!("/api/v2/playtime/sessions?title={title}"));
    let ss = ls["sessions"].as_array().cloned().unwrap_or_default();
    t.check("server has the session (device, uid, secs)", ss.len() == 1 && ss[0]["device"] == a.device.as_str() && ss[0]["uid"] == a.uid.as_str() && ss[0]["secs"] == 720 && ss[0]["start"] == start, || ls.to_string());
    let totals = json!([{"uid": a.uid, "title": title, "playtime_s": 7200, "launches": 4, "first": now - 86400, "last": now}]).to_string();
    let r = a.abi.play_totals(&totals);
    t.check("system totals uploaded", r["sent"] == true, || r.to_string());
    let r = a.abi.play_totals(&totals);
    t.check("unchanged totals are not sent again", r["unchanged"] == true, || r.to_string());
    let lib = get("/api/v2/library");
    let g = lib["games"].as_array().cloned().unwrap_or_default().into_iter().find(|g| g["title"] == title).unwrap_or(Value::Null);
    t.check("library: time = max(system 7200, sessions 720)", g["secs"] == 7200 && g["launches"] == 4, || g.to_string());
    // icons dropped by the shell into work/icons
    fs::create_dir_all(format!("{}/icons", a.work)).unwrap();
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpg.extend(urandom(500));
    fs::write(format!("{}/icons/{title}.jpg", a.work), &jpg).unwrap();
    let r = a.cmd("play_sync");
    t.check("play_sync uploads the missing icon", r["icons"]["uploaded"] == 1, || r.to_string());
    let r = a.cmd("play_sync");
    t.check("icon not uploaded twice", r["icons"]["uploaded"] == 0, || r.to_string());
    let m = web.request("GET", &format!("/media/{title}/icon"), &[("Authorization", auth.clone())], Body::None, Sink::Mem);
    t.check("server serves the console icon", matches!(&m, Ok(x) if x.ok() && x.body == jpg), || format!("{:?}", m.map(|x| (x.status, x.body.len()))));
    // offline: the session stays queued and goes up later
    let work = format!("{base}/sim-off/work");
    fs::create_dir_all(&work).unwrap();
    fs::write(format!("{work}/config.ini"), format!("server=http://127.0.0.1:9\ntoken=x\ndevice={}\n", a.device)).unwrap();
    {
        let off = Abi::open(&work, &format!("{work}/config.ini")).unwrap();
        off.command(&format!("play_begin {} {title} {}", a.uid, now - 300));
        off.command(&format!("play_tick 200 {}", now - 100));
        let r = off.command(&format!("play_end {}", now - 100));
        t.check("offline: session kept in the queue", r["queued"] == true && r["upload"]["ok"] == false && off.status()["play"]["queued"] == 1, || r.to_string());
    }
    let tok = a.abi.status();
    let _ = tok;
    let ini = fs::read_to_string(format!("{}/config.ini", a.work)).unwrap_or_default();
    let server_tok = ini.lines().find_map(|l| l.strip_prefix("token=")).unwrap_or("").to_string();
    fs::write(format!("{work}/config.ini"), format!("server={server}\ntoken={server_tok}\ndevice={}\n", a.device)).unwrap();
    {
        let on = Abi::open(&work, &format!("{work}/config.ini")).unwrap();
        let r = on.refresh();
        t.check("back online: refresh uploads the queued session", r["play"]["sessions"]["sent"] == 1 && on.status()["play"]["queued"] == 0, || r.to_string());
    }
    // pair_code in config.ini (consoles that cannot type a host name)
    let cl = Client::new(server, "", "").unwrap();
    let r = cl.request("POST", "/api/v2/pair/start", &[("Authorization", auth.clone())], Body::Bytes(b""), Sink::Mem);
    let code = r.ok().and_then(|x| x.json().ok()).map(|v| v["code"].as_str().unwrap_or("").to_string()).unwrap_or_default();
    let work = format!("{base}/sim-code/work");
    fs::create_dir_all(&work).unwrap();
    let cfg = format!("{work}/config.ini");
    fs::write(&cfg, format!("server={server}\npair_code={code}\ndevice=selftest-code-{}\n", hex(&urandom(3)))).unwrap();
    let pc = Abi::open(&work, &cfg).unwrap();
    let r = pc.refresh();
    let ini = fs::read_to_string(&cfg).unwrap_or_default();
    t.check("pair_code: paired at the first refresh, code removed from config.ini", r["ok"] == true && pc.status()["configured"] == true && !ini.contains("pair_code") && ini.contains("token="), || format!("{r} {ini}"));
    fs::write(&cfg, format!("server={server}\npair_code=000000\n")).unwrap();
    let pc2 = Abi::open(&work, &cfg).unwrap();
    pc2.refresh();
    t.check("wrong pair_code is dropped (not retried forever)", !fs::read_to_string(&cfg).unwrap_or_default().contains("pair_code"), String::new);
}

pub fn run(server: &str, token: &str) -> i32 {
    let server = server.trim_end_matches('/');
    let mut t = T { pass: 0, fail: 0 };
    let base = format!("{}/savesync-selftest-{}", std::env::temp_dir().display(), hex(&urandom(4)));
    let _ = fs::remove_dir_all(&base);
    let title = format!("01{}", hex(&urandom(7)));
    let title2 = format!("01{}", hex(&urandom(7)));
    println!("selftest against {server}\nwork dir {base}\ntitle {title} (second title {title2})");

    // server reachable?
    let probe = Client::new(server, token, "probe").and_then(|c| c.get_json("/api/v2/ping"));
    match probe {
        Ok(v) if v["ok"] == true => println!("server ok: version {}", v["version"]),
        other => {
            eprintln!("cannot reach the server API at {server}: {other:?}");
            return 1;
        }
    }
    let a = Sim::new(&base, "sim-a", server, token);
    let b = Sim::new(&base, "sim-b", server, token);
    let c = Sim::new(&base, "sim-c", server, token);
    t.check("three consoles have different uids", a.uid != b.uid && b.uid != c.uid && a.uid != c.uid, String::new);
    let pa = a.abi.status()["users"][0]["profile"].clone();
    // consoles get their own group; the owner moves b and c into a's group (DESIGN 8.1)
    let admin = Client::new(server, token, "selftest").unwrap();
    for s in [&b, &c] {
        let r = admin.send_json("PUT", "/api/v2/profiles/map", &json!({"device": s.device, "uid": s.uid, "profile": pa}));
        t.check("move console into a's group", matches!(&r, Ok(x) if x.ok()), || format!("{:?}", r.map(|x| x.text())));
        s.abi.register(&json!([{"uid": s.uid, "nickname": NICK}]).to_string());
    }
    let pb = b.abi.status()["users"][0]["profile"].clone();
    let pc = c.abi.status()["users"][0]["profile"].clone();
    t.check("members moved into one group share it", pa == pb && pb == pc && pa.is_string(), || format!("{pa} {pb} {pc}"));

    // ---- 1. first upload ----------------------------------------------------------------
    t.section("first upload");
    let mut sav = urandom(60_000);
    sav.extend(std::iter::repeat_n(7u8, 40_000));
    a.write(&title, "slot1/save.dat", &sav);
    a.write(&title, "settings.cfg", b"volume=5");
    a.write(&title, "slot2/empty.bin", b"");
    fs::create_dir_all(format!("{}/emptydir", a.root(&title))).unwrap();
    let d = a.launch(&title);
    t.check("launch with no cloud save: nothing to do", d["action"] == "none" && d["remote"].is_null(), || d.to_string());
    let d = a.exit(&title);
    t.check("exit with local changes: upload prompt", d["action"] == "upload" && s(&d["prompt"], "title") == "上传存档到云端？", || d.to_string());
    t.check("upload buttons are 上传 / 不上传 / 总是上传此游戏", btn_labels(&d) == ["上传", "不上传", "总是上传此游戏"], || format!("{:?}", btn_labels(&d)));
    t.check("prompt body names the game", s(&d["prompt"], "body").contains(NAME), || d.to_string());
    let meta = SaveMeta::account_save(u64::from_str_radix(&title, 16).unwrap(), unhex(&a.uid).unwrap().try_into().unwrap());
    let r = a.abi.upload(&a.sj(&title), &b64_encode(&meta.encode()), false);
    t.check("upload (meta passed by the shell) succeeds as rev 1", r["ok"] == true && r["result"] == "uploaded" && r["rev"] == 1, || r.to_string());
    t.check("state: synced", a.status_of(&title) == "synced", || a.entry(&title).to_string());
    let d = a.exit(&title);
    t.check("exit again: in sync, nothing", d["action"] == "none", || d.to_string());
    let r = a.upload(&title, false);
    t.check("uploading identical content is a no-op (unchanged)", r["ok"] == true && r["result"] == "unchanged" && r["rev"] == 1, || r.to_string());

    // ---- 2. second console, empty save ----------------------------------------------------
    t.section("second console gets the save");
    b.ensure(&title);
    let d = b.launch(&title);
    t.check("empty local save, cloud has one: update", d["action"] == "update" && d["first_contact"] == true, || d.to_string());
    t.check("update prompt text", s(&d["prompt"], "title") == "云端有新存档" && s(&d["prompt"], "body").contains("来自 sim-a"), || d["prompt"].to_string());
    t.check("update buttons", btn_labels(&d) == ["更新并重启游戏", "使用本机存档"], || format!("{:?}", btn_labels(&d)));
    let r = b.apply(&title, Commit::Ok);
    t.check("apply update", r["ok"] == true && r["result"] == "updated" && r["relaunch"] == true, || r.to_string());
    t.check("local save equals the uploader's", b.hash(&title) == a.hash(&title), String::new);
    t.check("empty dir and empty file survived", std::path::Path::new(&format!("{}/emptydir", b.root(&title))).is_dir() && b.read(&title, "slot2/empty.bin").is_empty(), String::new);
    let d = b.launch(&title);
    t.check("launch again: in sync", d["action"] == "none" && b.status_of(&title) == "synced", || d.to_string());

    // ---- 3. B changes, A prefetches and updates -------------------------------------------
    t.section("changes flow back (prefetch)");
    b.write(&title, "settings.cfg", b"volume=9");
    let d = b.exit(&title);
    t.check("B exit: upload", d["action"] == "upload", || d.to_string());
    let r = b.upload(&title, false);
    t.check("B upload is rev 2", r["ok"] == true && r["rev"] == 2, || r.to_string());
    a.abi.register(&json!([{"uid": a.uid, "nickname": NICK}]).to_string());
    let r = a.abi.refresh();
    t.check("A refresh", r["ok"] == true && r["online"] == true, || r.to_string());
    t.check("A status shows update_available", a.status_of(&title) == "update_available", || a.entry(&title).to_string());
    let r = a.abi.prefetch();
    t.check("A prefetch downloads one zip", r["fetched"] == 1 && r["errors"] == 0, || r.to_string());
    let cached = fs::read_dir(format!("{}/cache", a.work)).map(|d| d.count()).unwrap_or(0);
    t.check("cache holds it", cached == 1, || format!("{cached} files"));
    let r2 = a.abi.prefetch();
    t.check("second prefetch is a no-op", r2["fetched"] == 0, || r2.to_string());
    let d = a.launch(&title);
    t.check("A launch: update", d["action"] == "update" && d["remote"]["rev"] == 2 && d["remote"]["device"] == "sim-b", || d.to_string());
    let r = a.apply(&title, Commit::Ok);
    t.check("A apply (from cache)", r["ok"] == true && a.read(&title, "settings.cfg") == "volume=9", || r.to_string());
    t.check("cache cleaned after apply", fs::read_dir(format!("{}/cache", a.work)).map(|d| d.count()).unwrap_or(9) == 0, String::new);

    // ---- 4. policies ------------------------------------------------------------------------
    t.section("per-game policies");
    t.check("set_policy rejects garbage", !a.abi.set_policy(&a.uid, &title, "sometimes", "ask"), String::new);
    t.check("set_policy down=always", a.abi.set_policy(&a.uid, &title, "always", "ask"), String::new);
    b.write(&title, "settings.cfg", b"volume=3");
    b.exit(&title);
    let r = b.upload(&title, false);
    t.check("B upload rev 3", r["rev"] == 3, || r.to_string());
    let d = a.launch(&title);
    t.check("policy always: automatic update, no prompt", d["action"] == "update" && d["auto"] == true && d["prompt"].is_null(), || d.to_string());
    let r = a.apply(&title, Commit::Ok);
    t.check("auto update applied", r["ok"] == true && a.read(&title, "settings.cfg") == "volume=3", || r.to_string());
    a.abi.set_policy(&a.uid, &title, "ask", "never");
    a.write(&title, "settings.cfg", b"volume=4");
    let d = a.exit(&title);
    t.check("policy never: no upload decision, stays pending", d["action"] == "none" && a.status_of(&title) == "pending_upload", || d.to_string());
    a.abi.set_policy(&a.uid, &title, "ask", "always");
    let d = a.exit(&title);
    t.check("policy always (upload): automatic", d["action"] == "upload" && d["auto"] == true, || d.to_string());
    let r = a.upload(&title, false);
    t.check("A upload rev 4", r["ok"] == true && r["rev"] == 4, || r.to_string());
    a.abi.set_policy(&a.uid, &title, "ask", "ask");
    b.launch(&title);
    let r = b.apply(&title, Commit::Ok);
    t.check("B follows to rev 4", r["ok"] == true && b.read(&title, "settings.cfg") == "volume=4", || r.to_string());

    // ---- 5. conflict: keep local --------------------------------------------------------------
    t.section("conflict: keep local");
    a.write(&title, "settings.cfg", b"volume=A-local");
    b.write(&title, "settings.cfg", b"volume=B-wins-first");
    b.exit(&title);
    let r = b.upload(&title, false);
    t.check("B uploads rev 5", r["ok"] == true && r["rev"] == 5, || r.to_string());
    let d = a.launch(&title);
    t.check("A launch: conflict", d["action"] == "conflict" && d["local_changed"] == true && d["remote_changed"] == true, || d.to_string());
    t.check("conflict buttons", btn_labels(&d) == ["使用云端存档（本机存档会备份）", "使用本机存档"], || format!("{:?}", btn_labels(&d)));
    t.check("conflict status", a.status_of(&title) == "conflict", || a.entry(&title).to_string());
    let r = a.cmd(&format!("keep_local {} {title}", a.uid));
    t.check("keep_local", r["ok"] == true, || r.to_string());
    t.check("then pending_upload", a.status_of(&title) == "pending_upload", || a.entry(&title).to_string());
    let d = a.exit(&title);
    t.check("exit: plain upload now (no conflict)", d["action"] == "upload", || d.to_string());
    let r = a.upload(&title, false);
    t.check("A's version becomes rev 6", r["ok"] == true && r["rev"] == 6, || r.to_string());
    b.launch(&title);
    b.apply(&title, Commit::Ok);
    t.check("B follows", b.read(&title, "settings.cfg") == "volume=A-local", || b.read(&title, "settings.cfg"));

    // ---- 6. conflict: use server (backup) --------------------------------------------------------
    t.section("conflict: use server");
    a.write(&title, "settings.cfg", b"volume=A-lost");
    let a_lost = a.hash(&title);
    let bk_before = a.backups(&title).len();
    b.write(&title, "settings.cfg", b"volume=B-server");
    b.exit(&title);
    let r = b.upload(&title, false);
    t.check("B uploads rev 7", r["ok"] == true && r["rev"] == 7, || r.to_string());
    let d = a.launch(&title);
    t.check("A launch: conflict", d["action"] == "conflict", || d.to_string());
    let r = a.apply(&title, Commit::Ok);
    t.check("A uses the server save", r["ok"] == true && a.hash(&title) == b.hash(&title), || r.to_string());
    let bk = a.backups(&title);
    t.check("a backup of the local save was made", bk.len() == bk_before + 1, || format!("{bk:?}"));
    t.check("backup contains the replaced save", bk.last().map(|p| zip_content_hash(p, 1 << 30).ok() == Some(a_lost.clone())).unwrap_or(false), || format!("{bk:?}"));

    // ---- 7. exit conflict / 409 / force -----------------------------------------------------------
    t.section("exit conflict (cloud moved meanwhile)");
    b.write(&title, "settings.cfg", b"volume=B-8");
    b.exit(&title);
    let r = b.upload(&title, false);
    t.check("B uploads rev 8", r["ok"] == true && r["rev"] == 8, || r.to_string());
    a.write(&title, "settings.cfg", b"volume=A-9");
    a.abi.refresh();
    let d = a.exit(&title);
    t.check("A exit: conflict prompt", d["action"] == "conflict" && s(&d["prompt"], "title") == "云端存档已被 sim-b 更新", || d.to_string());
    t.check("exit conflict buttons", btn_labels(&d) == ["覆盖云端", "不上传"], || format!("{:?}", btn_labels(&d)));
    let r = a.upload(&title, false);
    t.check("plain upload with a stale base: 409 conflict", r["ok"] == false && r["result"] == "conflict", || r.to_string());
    t.check("status conflict", a.status_of(&title) == "conflict", || a.entry(&title).to_string());
    let r = a.upload(&title, true);
    t.check("force upload overwrites (rev 9)", r["ok"] == true && r["rev"] == 9, || r.to_string());
    let d = b.launch(&title);
    t.check("B sees the forced version as update", d["action"] == "update", || d.to_string());
    b.apply(&title, Commit::Ok);

    // ---- 8. leases -------------------------------------------------------------------------------
    t.section("leases");
    let r = a.cmd(&format!("lease {} {title}", a.uid));
    t.check("A takes the lease", r["ok"] == true, || r.to_string());
    b.write(&title, "settings.cfg", b"volume=B-lease");
    let r = b.upload(&title, false);
    t.check("B upload while A holds the lease: locked (423)", r["ok"] == false && r["result"] == "locked", || r.to_string());
    t.check("B status locked", b.status_of(&title) == "locked", || b.entry(&title).to_string());
    a.cmd(&format!("unlease {} {title}", a.uid));
    let r = b.upload(&title, false);
    t.check("after the lease is released B uploads (rev 10)", r["ok"] == true && r["rev"] == 10, || r.to_string());
    a.launch(&title);
    a.apply(&title, Commit::Ok);
    a.write(&title, "settings.cfg", b"volume=A-11");
    a.exit(&title);
    let r = a.upload(&title, false);
    t.check("A uploads rev 11", r["ok"] == true && r["rev"] == 11, || r.to_string());
    a.cmd(&format!("lease {} {title}", a.uid));
    b.abi.refresh();
    let d = b.launch(&title);
    let r = if d["action"] == "update" { b.apply(&title, Commit::Ok) } else { Value::Null };
    t.check("B cannot take A's newer save while A plays", d["action"] == "locked" || r["result"] == "locked", || format!("{d} / {r}"));
    a.cmd(&format!("unlease {} {title}", a.uid));
    let r = b.apply(&title, Commit::Ok);
    t.check("after release B can update", r["ok"] == true && b.hash(&title) == a.hash(&title), || r.to_string());

    // ---- 9. history, restore, rollback -------------------------------------------------------------
    t.section("history, restore, rollback");
    let r = a.cmd(&format!("history {} {title}", a.uid));
    let n = r["history"].as_array().map(|h| h.len()).unwrap_or(0);
    t.check("history lists the revisions", r["ok"] == true && n >= 10, || r.to_string());
    let hj: Value = fs::read_to_string(format!("{}/history.json", a.work)).ok().and_then(|x| serde_json::from_str(&x).ok()).unwrap_or(Value::Null);
    t.check("history.json written with updated(ms)", hj["updated"].as_i64().unwrap_or(0) > 1_000_000_000_000 && hj["history"].is_array() && hj["uid"] == a.uid.as_str(), || hj.to_string());
    let (s1, s2) = (a.abi.status()["updated"].as_i64().unwrap_or(0), a.abi.status()["updated"].as_i64().unwrap_or(0));
    t.check("status.json updated is ms and increases", s1 > 1_000_000_000_000 && s2 > s1, || format!("{s1} {s2}"));
    let r = a.cmd(&format!("restore {} {title} 1", a.uid));
    t.check("restore returns an apply follow-up", r["followup"]["op"] == "apply_update" && r["followup"]["rev"] == 1, || r.to_string());
    let r = a.abi.apply_update(&a.sj_rev(&title, 1), Commit::Ok);
    a.release(&title);
    t.check("restore of rev 1 applied", r["ok"] == true && r["restored_rev"] == 1 && a.read(&title, "settings.cfg") == "volume=5", || r.to_string());
    t.check("restored save is pending upload", a.status_of(&title) == "pending_upload", || a.entry(&title).to_string());
    let r = a.upload(&title, false);
    t.check("uploading the restored save makes a new head (rev 12)", r["ok"] == true && r["rev"] == 12, || r.to_string());
    let r = b.cmd(&format!("rollback {} {title} 2", b.uid));
    t.check("rollback to rev 2 on the server", r["ok"] == true && r["followup"]["op"] == "apply_update", || r.to_string());
    let r = b.apply(&title, Commit::Ok);
    t.check("B downloads the rolled-back head", r["ok"] == true && b.read(&title, "settings.cfg") == "volume=9", || r.to_string());
    a.launch(&title);
    a.apply(&title, Commit::Ok);

    // ---- 10. first contact -------------------------------------------------------------------------
    t.section("first contact");
    c.ensure(&title);
    for (rel, data) in [("slot1/save.dat", sav.clone()), ("settings.cfg", b"volume=9".to_vec()), ("slot2/empty.bin", vec![])] {
        c.write(&title, rel, &data);
    }
    fs::create_dir_all(format!("{}/emptydir", c.root(&title))).unwrap();
    let d = c.launch(&title);
    t.check("identical local save: silently adopted", d["action"] == "none" && d["adopted"] == true && c.status_of(&title) == "synced", || d.to_string());
    a.write(&title2, "game.sav", b"cloud data");
    a.launch(&title2);
    a.exit(&title2);
    let r = a.upload(&title2, false);
    t.check("second title uploaded", r["ok"] == true && r["rev"] == 1, || r.to_string());
    c.write(&title2, "game.sav", b"different local data");
    let d = c.launch(&title2);
    t.check("different local save: conflict", d["action"] == "conflict" && d["first_contact"] == true, || d.to_string());
    t.check("never touched without a decision", c.read(&title2, "game.sav") == "different local data", String::new);
    let st = c.abi.status();
    t.check("status.json exists with online=true", st["online"] == true && fs::metadata(format!("{}/status.json", c.work)).is_ok(), || st.to_string());

    // ---- 11. failed write -> backup restored ----------------------------------------------------------
    t.section("failed write");
    a.write(&title, "settings.cfg", b"volume=fw");
    a.write(&title, "slot1/extra.bin", &urandom(5000));
    a.exit(&title);
    let r = a.upload(&title, false);
    t.check("A uploads a change", r["ok"] == true, || r.to_string());
    let d = b.launch(&title);
    t.check("B: update available", d["action"] == "update", || d.to_string());
    let before = b.hash(&title);
    let r = b.apply(&title, Commit::FailOnce(3));
    t.check("commit failure in the middle: result restored", r["ok"] == false && r["result"] == "restored", || r.to_string());
    t.check("local save is exactly as before", b.hash(&title) == before, String::new);
    t.check("not blocked, update still available", b.status_of(&title) == "update_available", || b.entry(&title).to_string());
    let r = b.apply(&title, Commit::Ok);
    t.check("retry works", r["ok"] == true && b.hash(&title) == a.hash(&title), || r.to_string());

    // ---- 12. sticky failure -> blocked -> recovers -----------------------------------------------------
    t.section("sticky failure: blocked");
    a.write(&title, "settings.cfg", b"volume=blocked-test");
    a.exit(&title);
    a.upload(&title, false);
    b.launch(&title);
    let r = b.apply(&title, Commit::Sticky);
    t.check("restore fails too: blocked", r["ok"] == false && r["result"] == "blocked" && r["blocked"] == true, || r.to_string());
    t.check("status blocked", b.status_of(&title) == "blocked", || b.entry(&title).to_string());
    b.write(&title, "settings.cfg", b"garbage");
    let d = b.exit(&title);
    t.check("blocked save is never uploaded (exit)", d["action"] == "blocked", || d.to_string());
    let r = b.upload(&title, true);
    t.check("blocked save is never uploaded (upload refused)", r["ok"] == false && r["result"] == "blocked", || r.to_string());
    let d = b.launch(&title);
    t.check("launch offers the cloud save to recover", d["action"] == "update" && s(&d["prompt"], "title") == "本机存档异常", || d.to_string());
    let r = b.apply(&title, Commit::Ok);
    t.check("successful download clears blocked", r["ok"] == true && b.status_of(&title) == "synced" && b.hash(&title) == a.hash(&title), || r.to_string());

    // ---- 13. offline ---------------------------------------------------------------------------------------
    t.section("offline server");
    let off_cfg = format!("{}/offline.ini", b.work);
    fs::write(&off_cfg, "server=http://127.0.0.1:1\ntoken=x\ndevice=sim-b\n").unwrap();
    let state_before = fs::read(format!("{}/state.json", b.work)).unwrap();
    let hash_before = b.hash(&title);
    {
        let off = Abi::open(&b.work, &off_cfg).unwrap();
        let r = off.refresh();
        t.check("refresh: offline", r["ok"] == false && r["result"] == "offline", || r.to_string());
        t.check("status: online=false", off.status()["online"] == false, || off.status().to_string());
        b.write(&title, "settings.cfg", b"offline edit");
        let h2 = b.hash(&title);
        let d = off.check_launch(&b.sj(&title));
        t.check("launch decision: offline, nothing to do", d["action"] == "offline" && d["prompt"].is_null(), || d.to_string());
        let d = off.check_exit(&b.sj(&title));
        t.check("exit decision: offline", d["action"] == "offline", || d.to_string());
        let r = off.upload(&b.sj(&title), "", false);
        t.check("upload: offline error", r["ok"] == false && r["result"] == "offline", || r.to_string());
        let r = off.apply_update(&b.sj(&title), Commit::Ok);
        t.check("apply: offline error, save untouched", r["ok"] == false && b.hash(&title) == h2, || r.to_string());
    }
    t.check("state.json untouched while offline", fs::read(format!("{}/state.json", b.work)).unwrap() == state_before, String::new);
    t.check("local save untouched (apart from our own edit)", hash_before != b.hash(&title) && b.read(&title, "settings.cfg") == "offline edit", String::new);
    b.write(&title, "settings.cfg", &fs::read(format!("{}/settings.cfg", a.root(&title))).unwrap());
    let d = b.launch(&title);
    t.check("back online: normal decisions again", d["action"] == "none", || d.to_string());

    // ---- 14. JKSV upload through /dav ------------------------------------------------------------------------
    t.section("JKSV-style upload through WebDAV");
    match (std::env::var("SAVESYNC_USER"), std::env::var("SAVESYNC_PASS")) {
        (Ok(user), Ok(pass)) if !user.is_empty() => {
            let jdir = format!("{base}/jksv-save");
            fs::create_dir_all(format!("{jdir}/slot1")).unwrap();
            fs::write(format!("{jdir}/settings.cfg"), "volume=from-JKSV").unwrap();
            fs::write(format!("{jdir}/slot1/save.dat"), urandom(3000)).unwrap();
            let mut m = SaveMeta::account_save(u64::from_str_radix(&title, 16).unwrap(), unhex(&a.uid).unwrap().try_into().unwrap());
            m.save_size = 0x80_0000;
            m.journal_size = 0x40_0000;
            let zip = format!("{base}/jksv.zip");
            let info = write_zip_from_dir(&jdir, &m.encode(), &zip).unwrap();
            let cl = Client::new(server, "", "").unwrap();
            let auth = format!("Basic {}", b64_encode(format!("{user}:{pass}").as_bytes()));
            let url = format!("/dav/{}/{}", title.to_uppercase(), url_escape(&format!("{NICK} - 2026.11.25 @ 10.00.00.zip")));
            let r = cl.request("PUT", &url, &[("Authorization", auth.clone()), ("Content-Type", "application/zip".into())], Body::File(&zip), Sink::Mem);
            let ok = matches!(&r, Ok(x) if x.ok());
            t.check("PUT /dav/<TITLE>/<nickname> - date.zip accepted", ok, || format!("{:?}", r.map(|x| (x.status, x.text()))));
            if ok {
                a.abi.refresh();
                let d = a.launch(&title);
                t.check("console A: update available from device jksv", d["action"] == "update" && d["remote"]["device"] == "jksv" && d["remote"]["content"] == info.content.as_str(), || d.to_string());
                let r = a.apply(&title, Commit::Ok);
                t.check("A applies the JKSV save", r["ok"] == true && a.read(&title, "settings.cfg") == "volume=from-JKSV" && a.hash(&title) == info.content, || r.to_string());
                b.abi.refresh();
                let d = b.launch(&title);
                t.check("console B sees it too", d["action"] == "update" && d["remote"]["device"] == "jksv", || d.to_string());
                b.apply(&title, Commit::Ok);
                // the folder listing (JKSV's view) contains the revision
                let l = cl.request("PROPFIND", &format!("/dav/{}/", title.to_uppercase()), &[("Authorization", auth), ("Depth", "1".into())], Body::None, Sink::Mem);
                t.check("PROPFIND of the title folder lists revisions", matches!(&l, Ok(x) if x.status == 207 && x.text().contains(".zip")), || format!("{:?}", l.map(|x| (x.status, x.text().chars().take(300).collect::<String>()))));
            }
        }
        _ => println!("  WARN  SAVESYNC_USER / SAVESYNC_PASS not set: skipping the JKSV /dav scenario"),
    }

    // ---- 14b. scan cache (launch checks never mount) -------------------------------------------------
    t.section("scan cache");
    let title3 = format!("01{}", hex(&urandom(7)));
    a.write(&title3, "game.sav", b"scan v1");
    let d = a.abi.check_launch(&a.sj_noroot(&title3));
    t.check("never scanned: none / not scanned", d["action"] == "none" && d["reason"] == "not scanned", || d.to_string());
    t.check("never scanned: ss_needs_scan = 1", a.abi.needs_scan(&a.uid, &title3, 10), String::new);
    let r = a.abi.scan(&a.sj(&title3), 10);
    t.check("ss_scan returns content and changed_since_last_sync", r["ok"] == true && r["changed_since_last_sync"] == true && r["content"] == a.hash(&title3).as_str(), || r.to_string());
    t.check("same commit id: no rescan needed", !a.abi.needs_scan(&a.uid, &title3, 10), String::new);
    t.check("new commit id: rescan needed", a.abi.needs_scan(&a.uid, &title3, 11), String::new);
    let d = a.abi.check_launch(&a.sj_noroot(&title3));
    t.check("rootless launch after scan, no cloud save: none", d["action"] == "none" && d["reason"] != "not scanned", || d.to_string());
    a.release(&title3);
    let d = a.abi.check_exit(&a.sj_noroot(&title3));
    t.check("rootless exit after scan: upload", d["action"] == "upload", || d.to_string());
    let r = a.upload(&title3, false);
    t.check("upload refreshes the scan cache", r["ok"] == true && a.entry(&title3)["scan_at"].as_i64().unwrap_or(0) > 0, || r.to_string());
    let d = a.abi.check_exit(&a.sj_noroot(&title3));
    t.check("rootless exit after upload: in sync", d["action"] == "none", || d.to_string());
    b.ensure(&title3);
    b.abi.scan(&b.sj(&title3), 5);
    let d = b.abi.check_launch(&b.sj_noroot(&title3));
    t.check("(a) rootless launch after scan of an empty save: update", d["action"] == "update", || d.to_string());
    let r = b.apply(&title3, Commit::Ok);
    t.check("apply (rooted) refreshes scan", r["ok"] == true && b.abi.check_launch(&b.sj_noroot(&title3))["action"] == "none", || r.to_string());
    b.release(&title3);
    a.write(&title3, "game.sav", b"scan v2");
    a.abi.scan(&a.sj(&title3), 12);
    let r = a.upload(&title3, false);
    t.check("A uploads v2", r["ok"] == true && r["rev"] == 2, || r.to_string());
    b.abi.refresh();
    let d = b.abi.check_launch(&b.sj_noroot(&title3));
    t.check("(a) rootless launch: cloud newer, local unchanged: update", d["action"] == "update", || d.to_string());
    b.apply(&title3, Commit::Ok);
    b.write(&title3, "game.sav", b"changed after scan");
    let d = b.abi.check_launch(&b.sj_noroot(&title3));
    t.check("(b) local change after the scan is not seen by a rootless launch", d["action"] == "none" && d["local_changed"] == false, || d.to_string());
    t.check("(b) new commit id: needs scan", b.abi.needs_scan(&b.uid, &title3, 6), String::new);
    let r = b.abi.scan(&b.sj(&title3), 6);
    t.check("(b) rescan sees the change", r["changed_since_last_sync"] == true, || r.to_string());
    let d = b.abi.check_exit(&b.sj_noroot(&title3));
    t.check("(b) rootless exit after rescan: upload", d["action"] == "upload", || d.to_string());
    let st = b.abi.status();
    t.check("status entries carry scan_at", st["saves"].as_array().map(|a| a.iter().any(|e| e["title"] == title3.as_str() && e["scan_at"].as_i64().unwrap_or(0) > 0)).unwrap_or(false), || st.to_string());

    // ---- 14c. on-console setup (pairing) ----------------------------------------------------------------
    t.section("pairing / configuration");
    match (std::env::var("SAVESYNC_USER"), std::env::var("SAVESYNC_PASS")) {
        (Ok(user), Ok(pass)) if !user.is_empty() => pairing(&mut t, server, token, &base, &user, &pass),
        _ => println!("  WARN  SAVESYNC_USER / SAVESYNC_PASS not set: skipping the pairing scenario"),
    }

    // ---- 14d. play time (DESIGN 9.5) --------------------------------------------------------------------------
    t.section("play time");
    match (std::env::var("SAVESYNC_USER"), std::env::var("SAVESYNC_PASS")) {
        (Ok(user), Ok(pass)) if !user.is_empty() => playtime(&mut t, server, &a, &title2, &base, &user, &pass),
        _ => println!("  WARN  SAVESYNC_USER / SAVESYNC_PASS not set: skipping the play time scenario"),
    }

    // ---- 15. status -----------------------------------------------------------------------------------------
    t.section("status");
    let st = a.abi.status();
    let ents = st["saves"].as_array().cloned().unwrap_or_default();
    t.check("status lists both titles with names and policies", ents.iter().any(|e| e["title"] == title.as_str() && e["title_name"] == NAME) && ents.iter().any(|e| e["title"] == title2.as_str()), || st.to_string());
    t.check("status has device, server and time", st["device"] == "sim-a" && st["server"] == server && st["time"].as_i64().unwrap_or(0) > 0, || st.to_string());
    let r = a.cmd("pause");
    let d = a.launch(&title);
    t.check("pause: decisions are suppressed", r["ok"] == true && d["action"] == "none" && d["reason"] == "paused", || d.to_string());
    a.cmd("resume");
    let r = a.cmd("sync");
    t.check("sync command refreshes and prefetches", r["ok"] == true, || r.to_string());
    let r = a.cmd("bogus");
    t.check("unknown command is an error", r["ok"] == false, || r.to_string());

    println!("\n{} passed, {} failed", t.pass, t.fail);
    if t.fail == 0 {
        let _ = fs::remove_dir_all(&base);
        0
    } else {
        println!("work dir kept for inspection: {base}");
        1
    }
}
