//! DESIGN 9.3 / 9.4: game library (titledb, console reports, media) and play time.
mod common;
use axum::http::Request;
use common::*;
use serde_json::json;

const DEV: &str = "switch-a";
const T1: &str = "0100000000010000";
const T2: &str = "0100000000020000";
const T3: &str = "0100000000030000";

async fn dev_post(app: &App, path: &str, v: serde_json::Value) -> Resp {
    app.api("POST", path, DEV, serde_json::to_vec(&v).unwrap()).await
}

fn sess(uid_n: u8, title: &str, start: i64, secs: i64) -> serde_json::Value {
    json!({"uid": uid(uid_n), "title": title, "start": start, "end": start + secs, "secs": secs})
}

/// 2026-01-10 00:00:00 UTC
const DAY0: i64 = 1_768_003_200;

#[tokio::test]
async fn titledb_parse_keeps_wanted_base_titles_and_merges_regions() {
    let app = App::new();
    let dir = app.root().join("library").join("titledb");
    std::fs::create_dir_all(&dir).unwrap();
    // CN: name only for T1; US: full record for T1, plus T2, a DLC id and an unwanted title
    std::fs::write(
        dir.join("CN.zh.json"),
        serde_json::to_vec(&json!({
            "1": {"id": "0100000000010000", "name": "塞尔达", "publisher": null, "iconUrl": null, "screenshots": null},
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("US.en.json"),
        serde_json::to_vec(&json!({
            "2": {"id": "0100000000010000", "name": "Zelda", "publisher": "Nintendo", "releaseDate": 20230512, "iconUrl": "https://img-eshop.cdn.nintendo.net/i/a.jpg",
                  "bannerUrl": "https://img-eshop.cdn.nintendo.net/i/b.jpg", "screenshots": ["https://img-eshop.cdn.nintendo.net/i/s0.jpg", "http://insecure/x.jpg"],
                  "description": "Adventure", "category": ["Adventure", null], "numberOfPlayers": 1, "extra": {"nested": [1,2,3]}},
            "3": {"id": "0100000000020000", "name": "Kart", "publisher": "Nintendo"},
            "4": {"id": "0100000000010001", "name": "DLC"},
            "5": {"id": "0100000000990000", "name": "Unwanted"},
            "6": {"id": null, "name": "No id"},
            "7": {"id": "0100000000030000", "name": "Demo", "isDemo": true},
        }))
        .unwrap(),
    )
    .unwrap();
    // T1, T2 have play data; T3 is a demo; the unwanted title is nowhere
    let r = dev_post(&app, "/playtime/sessions", json!({"sessions":[sess(1, T1, DAY0, 600), sess(1, T2, DAY0 + 3600, 600), sess(1, T3, DAY0 + 7200, 600), sess(1, "0100000000010001", DAY0 + 9000, 60)]})).await;
    assert_eq!(r.json()["accepted"], 4);
    app.admin("PUT", "/admin/settings", Some(json!({"titledb":"CN.zh,US.en"}))).await;
    let wanted = app.st.wanted_titles();
    assert!(wanted.contains(T1) && wanted.contains(T2) && !wanted.contains("0100000000990000"));
    app.st.library.clone().refresh(wanted, false).await;
    let st = app.st.library.status();
    assert_eq!(st.state, "ok", "{}", st.error);
    let i = app.st.library.info(T1, "");
    assert_eq!(i["name"], "塞尔达", "CN first");
    assert_eq!(i["publisher"], "Nintendo", "filled from US");
    assert_eq!(i["release"], 20230512);
    assert_eq!(i["screenshots"].as_array().unwrap().len(), 1, "http dropped");
    assert_eq!(i["category"], json!(["Adventure"]));
    assert_eq!(i["banner"], format!("/media/{T1}/banner"));
    assert_eq!(app.st.library.info(T2, "")["name"], "Kart");
    assert_eq!(app.st.library.info(T3, "")["scraped"], false, "demo skipped");
    assert!(app.st.library.entry("0100000000990000").is_none());
    assert!(app.st.library.entry("0100000000010001").is_none_or(|e| e.scraped.is_none()), "DLC id not scraped");
}

#[tokio::test]
async fn console_reports_icons_overrides_and_media() {
    let app = App::new();
    // console name wins over the tenant's own name; library entry created
    let r = app.api("PUT", &format!("/titles/{T1}"), DEV, serde_json::to_vec(&json!({"name":"旷野之息","publisher":"任天堂","version":"1.6.0"})).unwrap()).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let i = app.st.library.info(T1, "fallback");
    assert_eq!(i["name"], "旷野之息");
    assert_eq!(i["publisher"], "任天堂");
    assert_eq!(i["version"], "1.6.0");
    assert_eq!(app.st.admin().store.title_name(T1), "旷野之息", "tenant name still set");
    // missing icons
    let m = dev_post(&app, "/library/missing", json!({"titles":[T1, T2, "bad"]})).await.json();
    assert_eq!(m["icons"], json!([T1, T2]));
    // icon upload: JPEG only
    let r = app.api("PUT", &format!("/titles/{T1}/icon"), DEV, b"not a jpeg".to_vec()).await;
    assert_eq!(r.status, 400);
    let jpeg = [&[0xFFu8, 0xD8, 0xFF, 0xE0][..], &[7u8; 100][..]].concat();
    assert_eq!(app.api("PUT", &format!("/titles/{T1}/icon"), DEV, jpeg.clone()).await.status, 200);
    assert_eq!(dev_post(&app, "/library/missing", json!({"titles":[T1, T2]})).await.json()["icons"], json!([T2]));
    // media: console icon, placeholder svg, 404 banner, needs a login
    let r = app.basic_req("GET", &format!("/media/{T1}/icon"), vec![], &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.hdr("content-type"), "image/jpeg");
    assert_eq!(r.body.to_vec(), jpeg);
    let r = app.basic_req("GET", &format!("/media/{T2}/icon"), vec![], &[]).await;
    assert_eq!(r.hdr("content-type"), "image/svg+xml");
    assert_eq!(app.basic_req("GET", &format!("/media/{T2}/banner"), vec![], &[]).await.status, 404);
    assert_eq!(app.basic_req("GET", &format!("/media/{T2}/../../x"), vec![], &[]).await.status, 404);
    assert_eq!(app.send(Request::builder().uri(format!("/media/{T1}/icon")), vec![]).await.status, 401);
    // admin override wins over everything; empty override clears
    app.admin("PUT", &format!("/admin/library/{T1}"), Some(json!({"name":"BotW"}))).await;
    assert_eq!(app.st.library.info(T1, "")["name"], "BotW");
    app.admin("PUT", &format!("/admin/library/{T1}"), Some(json!({}))).await;
    assert_eq!(app.st.library.info(T1, "")["name"], "旷野之息");
    // the web may rename for its own tenant but does not change the console report
    app.admin("PUT", &format!("/titles/{T1}"), Some(json!({"name":"web name"}))).await;
    assert_eq!(app.st.library.info(T1, "")["console_name"], "旷野之息");
}

#[tokio::test]
async fn sessions_validation_dedup_and_totals() {
    let app = App::new();
    let now = app.st.now();
    let r = dev_post(
        &app,
        "/playtime/sessions",
        json!({"sessions":[
            sess(1, T1, DAY0, 3600),
            sess(1, T1, DAY0, 3600),                                   // dup in batch
            {"uid": uid(1), "title": T1, "start": DAY0, "end": DAY0 + 10, "secs": 500}, // secs > span
            {"uid": "zz", "title": T1, "start": DAY0, "end": DAY0 + 10, "secs": 5},
            {"uid": uid(1), "title": T1, "start": 1000, "end": 2000, "secs": 5},       // before 2017
            {"uid": uid(1), "title": T1, "start": now + 3*86400, "end": now + 3*86400 + 10, "secs": 5}, // future
        ]}),
    )
    .await;
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["accepted"], 1);
    assert_eq!(j["duplicate"], 1);
    assert_eq!(j["rejected"].as_array().unwrap().len(), 4);
    assert_eq!(dev_post(&app, "/playtime/sessions", json!({"sessions":[sess(1, T1, DAY0, 3600)]})).await.json()["duplicate"], 1);
    // device name from X-Device is required with the master token
    let r = app.api("POST", "/playtime/sessions", "", serde_json::to_vec(&json!({"sessions":[]})).unwrap()).await;
    assert_eq!(r.status, 400);
    // totals: last report wins; library = max(system, sessions)
    dev_post(&app, "/playtime/totals", json!({"totals":[{"uid":uid(1),"title":T1,"playtime_s":1000,"launches":3,"first":DAY0-86400,"last":DAY0}]})).await;
    app.register(DEV, &[(&uid(1), "Wil")]).await;
    let lib = app.admin("GET", "/library", None).await.json();
    let g = lib["games"].as_array().unwrap().iter().find(|g| g["title"] == T1).unwrap().clone();
    assert_eq!(g["secs"], 3600, "sessions beat a smaller system total");
    dev_post(&app, "/playtime/totals", json!({"totals":[{"uid":uid(1),"title":T1,"playtime_s":9000,"launches":5,"first":DAY0-86400,"last":DAY0+3600}]})).await;
    let lib = app.admin("GET", "/library", None).await.json();
    let g = lib["games"].as_array().unwrap().iter().find(|g| g["title"] == T1).unwrap().clone();
    assert_eq!(g["secs"], 9000);
    assert_eq!(g["launches"], 5);
    assert_eq!(g["first_played"], DAY0 - 86400);
    assert_eq!(g["members"], json!([format!("{DEV}|{}", uid(1))]));
    // persisted
    let app = app.restart(Opts::default());
    assert_eq!(app.st.admin().play.sessions().len(), 1);
    assert_eq!(app.st.admin().play.totals()[0].playtime_s, 9000);
    // console tokens cannot read the library
    assert_eq!(app.get("/library").await.status, 403);
}

#[tokio::test]
async fn stats_buckets_split_tz_and_member_moves() {
    let app = App::new();
    let ga = app.register(DEV, &[(&uid(1), "Wil"), (&uid(2), "Kid")]).await;
    // a session over local midnight in UTC+10 (tzo = -600): 2026-01-10 23:00 → 01:00 local
    let start = DAY0 + 13 * 3600; // 13:00 UTC = 23:00 local
    let mut list = vec![sess(1, T1, start, 7200)];
    // 9 more games, 60 s each, for the "other" bucket; one by the second member
    for i in 0..9u64 {
        let t = format!("{:016x}", 0x0100000000100000u64 + (i << 16));
        list.push(sess(if i == 0 { 2 } else { 1 }, &t, DAY0 + 20 * 86400 + i as i64 * 600, 60));
    }
    assert_eq!(dev_post(&app, "/playtime/sessions", json!({"sessions": list})).await.json()["accepted"], 10);
    let q = format!("/playtime/stats?from={}&to={}&bucket=day&split=title&tzo=-600", DAY0 - 86400, DAY0 + 40 * 86400);
    let s = app.admin("GET", &q, None).await.json();
    let b: Vec<_> = s["buckets"].as_array().unwrap().iter().filter(|b| b["secs"].as_i64().unwrap() > 0).cloned().collect();
    assert_eq!(b[0]["secs"], 3600, "first local day gets 23:00-24:00");
    assert_eq!(b[1]["secs"], 3600);
    assert_eq!(s["totals"]["secs"], 7200 + 9 * 60);
    assert_eq!(s["totals"]["games"], 10);
    assert_eq!(s["totals"]["sessions"], 10);
    let keys = s["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 9, "top 8 + other");
    assert_eq!(keys[0]["key"], T1);
    assert_eq!(keys[8]["key"], "_other");
    assert_eq!(keys[8]["secs"], 120, "10 games: the 2 smallest");
    assert_eq!(s["by_hour"][23], 3600);
    assert_eq!(s["by_hour"][0], 3600);
    assert_eq!(s["heatmap"]["2026-01-10"], 3600);
    assert_eq!(s["heatmap"]["2026-01-11"], 3600);
    // UTC view puts it all on one day
    let s0 = app.admin("GET", &q.replace("tzo=-600", "tzo=0"), None).await.json();
    assert_eq!(s0["heatmap"]["2026-01-10"], 7200);
    // weekly / monthly buckets
    let sm = app.admin("GET", &q.replace("bucket=day", "bucket=month"), None).await.json();
    assert_eq!(sm["buckets"].as_array().unwrap().iter().map(|b| b["secs"].as_i64().unwrap()).sum::<i64>(), 7200 + 540);
    assert!(sm["buckets"][0]["label"].as_str().unwrap().starts_with("2026-0"));
    // split by member, filter by member
    let sp = app.admin("GET", &q.replace("split=title", "split=member"), None).await.json();
    assert_eq!(sp["keys"].as_array().unwrap().len(), 2);
    assert_eq!(sp["keys"][1]["label"], format!("{DEV} · Kid"));
    let f = app.admin("GET", &format!("{q}&member={DEV}%7C{}", uid(2)), None).await.json();
    assert_eq!(f["totals"]["secs"], 60);
    // split by group follows a member move
    let gid = app.admin("POST", "/groups", Some(json!({"name":"Family"}))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.admin("PUT", "/profiles/map", Some(json!({"device":DEV,"uid":uid(2),"profile":gid,"carry":false}))).await.status, 200);
    let fg = app.admin("GET", &format!("{q}&group={gid}"), None).await.json();
    assert_eq!(fg["totals"]["secs"], 60);
    let fg2 = app.admin("GET", &format!("{q}&group={}", ga[0]), None).await.json();
    assert_eq!(fg2["totals"]["secs"], 7200 + 480);
    let sg = app.admin("GET", &q.replace("split=title", "split=group"), None).await.json();
    assert!(sg["keys"].as_array().unwrap().iter().any(|k| k["label"] == "Family"));
    // all-time range starts at the first session
    let all = app.admin("GET", "/playtime/stats?from=all&bucket=month&tzo=0", None).await.json();
    assert_eq!(all["totals"]["secs"], 7200 + 540);
}

#[tokio::test]
async fn detail_manual_sessions_collections_hidden() {
    let app = App::new();
    app.register(DEV, &[(&uid(1), "Wil")]).await;
    let now = app.st.now();
    dev_post(&app, "/playtime/sessions", json!({"sessions":[sess(1, T1, now - 3 * 86400, 1800), sess(1, T1, now - 86400, 1200)]})).await;
    let d = app.admin("GET", &format!("/library/{T1}?tzo=0"), None).await.json();
    assert_eq!(d["secs"], 3000);
    assert_eq!(d["secs_2w"], 3000);
    assert_eq!(d["sessions"], 2);
    assert_eq!(d["per_member"][0]["label"], format!("{DEV} · Wil"));
    assert_eq!(d["daily"].as_array().unwrap().len(), 90);
    assert_eq!(d["daily"].as_array().unwrap().iter().map(|x| x["secs"].as_i64().unwrap()).sum::<i64>(), 3000);
    assert_eq!(d["recent_sessions"].as_array().unwrap().len(), 2);
    // manual session for a member
    let member = format!("{DEV}|{}", uid(1));
    let r = app.admin("POST", "/playtime/sessions", Some(json!({"member": member, "title": T1, "start": now - 10 * 86400, "secs": 600}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(app.admin("POST", "/playtime/sessions", Some(json!({"member": member, "title": T1, "start": now - 10 * 86400, "secs": 600}))).await.status, 409);
    let ls = app.admin("GET", &format!("/playtime/sessions?title={T1}"), None).await.json();
    assert_eq!(ls["sessions"].as_array().unwrap().len(), 3);
    assert_eq!(ls["sessions"][2]["src"], "manual");
    // delete (tombstone survives restart and blocks a re-send)
    let r = app.admin("DELETE", "/playtime/sessions", Some(json!({"device": DEV, "uid": uid(1), "title": T1, "start": now - 3 * 86400}))).await;
    assert_eq!(r.status, 200);
    let app = app.restart(Opts::default());
    assert_eq!(app.st.admin().play.sessions().len(), 2);
    assert_eq!(dev_post(&app, "/playtime/sessions", json!({"sessions":[sess(1, T1, now - 3 * 86400, 1800)]})).await.json()["duplicate"], 1);
    // collections
    let c = app.admin("POST", "/collections", Some(json!({"name":"  RPG  ","titles":[T1, "BAD", T1]}))).await.json();
    assert_eq!(c["name"], "RPG");
    assert_eq!(c["titles"], json!([T1]));
    let cid = c["id"].as_str().unwrap();
    let r = app.admin("PUT", &format!("/collections/{cid}"), Some(json!({"titles":[T1, T2]}))).await;
    assert_eq!(r.json()["titles"], json!([T1, T2]));
    let lib = app.admin("GET", "/library", None).await.json();
    assert_eq!(lib["collections"].as_array().unwrap().len(), 1);
    let g = lib["games"].as_array().unwrap().iter().find(|g| g["title"] == T1).unwrap().clone();
    assert_eq!(g["collections"], json!([cid]));
    let st = app.admin("GET", &format!("/playtime/stats?from=all&collection={cid}&tzo=0"), None).await.json();
    assert_eq!(st["totals"]["secs"], 1800);
    // hidden
    assert_eq!(app.admin("PUT", &format!("/library/{T1}/hidden"), Some(json!({"hidden":true}))).await.status, 200);
    let lib = app.admin("GET", "/library", None).await.json();
    assert_eq!(lib["games"].as_array().unwrap().iter().find(|g| g["title"] == T1).unwrap()["hidden"], true);
    assert_eq!(app.admin("DELETE", &format!("/collections/{cid}"), None).await.status, 200);
    assert_eq!(app.admin("DELETE", &format!("/collections/{cid}"), None).await.status, 404);
}

#[tokio::test]
async fn library_lists_saves_without_play_time() {
    let app = App::new();
    let g = app.register(DEV, &[(&uid(1), "Wil")]).await.remove(0);
    let z = build_zip(TITLE, uid_bytes(1), &[("s.bin", b"x")]);
    assert_eq!(app.upload(&g, &title_hex(TITLE), &z, 0, DEV).await.status, 200);
    let lib = app.admin("GET", "/library", None).await.json();
    let games = lib["games"].as_array().unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0]["secs"], 0);
    assert_eq!(games[0]["saves"]["groups"], json!([g]));
    assert_eq!(games[0]["groups"], json!([g]));
}

#[tokio::test]
async fn user_renames_title_everywhere() {
    let app = App::new();
    let g = app.register(DEV, &[(&uid(1), "Wil")]).await.remove(0);
    let now = app.st.now();
    dev_post(&app, "/playtime/sessions", json!({"sessions":[sess(1, &title_hex(TITLE), now - 86400, 1800)]})).await;
    let z = build_zip(TITLE, uid_bytes(1), &[("s.bin", b"x")]);
    assert_eq!(app.upload(&g, &title_hex(TITLE), &z, 0, DEV).await.status, 200);
    let t = title_hex(TITLE);
    let d = app.admin("GET", &format!("/library/{t}?tzo=0"), None).await.json();
    let default = d["name"].as_str().unwrap().to_string();
    assert_eq!(d["custom_name"], "");
    // rename
    let r = app.admin("PUT", &format!("/library/{t}/name"), Some(json!({"name":"  我的自制软件 \n"}))).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["name"], "我的自制软件");
    let d = app.admin("GET", &format!("/library/{t}?tzo=0"), None).await.json();
    assert_eq!(d["name"], "我的自制软件");
    assert_eq!(d["default_name"], default.as_str());
    let lib = app.admin("GET", "/library", None).await.json();
    assert_eq!(lib["games"][0]["name"], "我的自制软件");
    let st = app.admin("GET", "/playtime/stats?from=all&bucket=month&split=title&tzo=0", None).await.json();
    assert_eq!(st["keys"][0]["label"], "我的自制软件");
    let saves = app.admin("GET", "/saves", None).await.json();
    assert_eq!(saves[0]["title_name"], "我的自制软件");
    // survives restart; empty name resets
    let app = app.restart(Opts::default());
    assert_eq!(app.admin("GET", "/library", None).await.json()["games"][0]["name"], "我的自制软件");
    let r = app.admin("PUT", &format!("/library/{t}/name"), Some(json!({"name":""}))).await.json();
    assert_eq!(r["name"], default.as_str());
    assert_eq!(r["custom_name"], "");
    assert_eq!(app.admin("PUT", "/library/BAD/name", Some(json!({"name":"x"}))).await.status, 400);
}

#[tokio::test]
async fn console_totals_carry_nacp_names() {
    let app = App::new();
    app.register(DEV, &[(&uid(1), "Wil")]).await;
    let hb = "05a0000000010000";
    dev_post(&app, "/playtime/totals", json!({"totals":[
        {"uid":uid(1),"title":hb,"playtime_s":600,"launches":2,"first":DAY0,"last":DAY0,"name":" 自制工具 "},
        {"uid":uid(1),"title":T1,"playtime_s":60,"launches":1,"first":DAY0,"last":DAY0}]})).await;
    let lib = app.admin("GET", "/library", None).await.json();
    let g = |t: &str| lib["games"].as_array().unwrap().iter().find(|g| g["title"] == t).unwrap().clone();
    assert_eq!(g(hb)["name"], "自制工具");
    assert_eq!(g(T1)["name"], T1.to_uppercase(), "no name sent: falls back to the id");
}
