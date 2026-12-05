#include <cassert>
#include <fstream>
#include <iostream>
#include <sstream>
#include "../source/model.hpp"

static std::string slurp(const std::string &p) {
    std::ifstream f(p, std::ios::binary);
    if (!f) { std::cerr << "cannot open " << p << "\n"; exit(2); }
    std::stringstream ss; ss << f.rdbuf(); return ss.str();
}
static int fails = 0;
#define CHECK(c) do { if (!(c)) { std::cerr << "FAIL line " << __LINE__ << ": " #c "\n"; fails++; } } while (0)

int main(int argc, char **argv) {
    std::string dir = argc > 1 ? argv[1] : ".";
    ss::StatusDoc st;
    ss::SaveEntry saved0;
    CHECK(ss::parse_status(slurp(dir + "/status.sample.json"), st));
    CHECK(st.online && !st.paused && st.device == "switch-oled" && st.saves.size() == 3);
    CHECK(st.saves[0].title_name == "塞尔达传说 王国之泪"); // \u escapes decoded to UTF-8
    CHECK(st.saves[0].base_rev == 3 && st.saves[0].remote_rev == 5 && st.saves[0].policy_up == "always");
    CHECK(st.saves[1].name() == "0100000000010000"); // fallback to title id
    CHECK(std::string(ss::state_info("conflict").label) == "冲突");
    CHECK(std::string(ss::state_info("locked").label) == "游戏中(其他设备)");
    CHECK(std::string(ss::state_info("cloud_only").label) == "仅云端");
    CHECK(std::string(ss::state_info("zzz").label) == "未知");
    CHECK(ss::policy_next("ask") == "always" && ss::policy_next("always") == "never" && ss::policy_next("never") == "ask");
    saved0 = st.saves[0];
    CHECK(!ss::parse_status("{\"saves\":[", st));
    CHECK(!ss::parse_status("", st));

    ss::HistoryDoc h;
    CHECK(ss::parse_history(slurp(dir + "/history.sample.json"), h));
    CHECK(h.revs.size() == 3 && h.revs[0].rev == 5 && h.revs[2].rev == 3 && h.revs[0].note == "rollback of 2");
    h.updated = -1; // missing "updated" -> falls back to file stamp
    ss::FileStamp before{100, 50}, same{100, 50}, changed{102, 400};
    const ss::SaveEntry &s0 = saved0;
    CHECK(ss::history_fresh(h, s0.uid, s0.title, before, changed, 1000));
    CHECK(!ss::history_fresh(h, s0.uid, s0.title, before, same, 1000));       // stale file
    CHECK(!ss::history_fresh(h, s0.uid, "0100000000010000", before, changed, 1000)); // other game
    h.updated = 1767225599999LL; CHECK(!ss::history_fresh(h, s0.uid, s0.title, before, changed, 1767225600000LL)); // stale (ms)
    h.updated = 1767225600001LL; CHECK(ss::history_fresh(h, s0.uid, s0.title, before, same, 1767225600000LL));   // fresh
    {   ss::HistoryDoc h2; CHECK(ss::parse_history("{\"updated\":1767225600500,\"uid\":\"a\",\"title\":\"b\",\"history\":[]}", h2));
        CHECK(h2.updated == 1767225600500LL); }
    {   ss::StatusDoc a, b; ss::parse_status("{\"updated\":5,\"saves\":[]}", a); ss::parse_status("{\"updated\":5,\"saves\":[]}", b);
        CHECK(a.updated == 5 && !ss::status_is_newer(a, b));
        ss::parse_status("{\"updated\":6,\"saves\":[]}", b); CHECK(ss::status_is_newer(a, b)); }

    const std::string u = s0.uid, t = s0.title;
    CHECK(ss::cmd_simple("sync") == "sync");
    CHECK(ss::cmd_save("upload", u, t) == "upload 0123456789abcdef0123456789abcdef 0100f2c0115b6000");
    CHECK(ss::cmd_save("keep_local", u, t) == "keep_local " + u + " " + t);
    CHECK(ss::cmd_restore(u, t, 4) == "restore " + u + " " + t + " 4");
    CHECK(ss::cmd_policy(u, t, "never", "always") == "policy " + u + " " + t + " never always");
    CHECK(ss::cmd_file_name(1767225600123LL) == "1767225600123.cmd");
    CHECK(ss::cmd_file_content("sync") == "sync\n");

    CHECK(ss::fmt_time(1767225600) == "2026-01-01 00:00");
    CHECK(ss::fmt_time(1767225600, 8 * 3600) == "2026-01-01 08:00");
    CHECK(ss::fmt_time(0) == "-");
    CHECK(ss::days_from_civil(2026, 1, 1) * 86400 == 1767225600);
    CHECK(ss::fmt_size(900) == "900B" && ss::fmt_size(1048576) == "1.0MB" && ss::fmt_size(2411724) == "2.3MB");

    // ---- settings ----
    {
        ss::StatusDoc d;
        CHECK(ss::parse_status("{\"configured\":false,\"auth_error\":true,\"device_default\":\"My Switch\",\"config\":{\"server\":\"http://10.0.0.5:8080\",\"device\":\"sw-1\",\"enabled\":false,\"relaunch\":true,\"idle_interval\":900,\"token_set\":true},\"pair\":{\"state\":\"error\",\"error\":\"bad code\",\"at\":7},\"test\":{\"state\":\"ok\",\"error\":\"\",\"at\":9,\"latency_ms\":42},\"saves\":[]}", d));
        CHECK(!d.configured && d.auth_error && d.config.server == "http://10.0.0.5:8080" && !d.config.enabled && d.config.idle_interval == 900 && d.config.token_set);
        CHECK(d.pair.state == "error" && d.test.latency_ms == 42 && d.device_default == "My Switch");
        CHECK(ss::pair_text(d.pair, false, true) == "失败: bad code" && ss::pair_text(d.pair, true, true) == "配对中…");
        CHECK(ss::test_text(d.test, false) == "成功 42 ms");
        ss::StatusDoc old; CHECK(ss::parse_status("{\"saves\":[]}", old)); CHECK(old.configured && !old.auth_error);
    }
    {
        // keyboard (host name or IP)
        CHECK(ss::server_text("http://Saves.Example.com:8080/") == "saves.example.com:8080");
        CHECK(ss::server_from_text("saves.example.com:8080") == "http://saves.example.com:8080");
        CHECK(ss::server_from_text("192.168.0.50:8080") == "http://192.168.0.50:8080");
        CHECK(ss::server_from_text("nas") == "http://nas");
        CHECK(ss::server_from_text("saves.example.com:443") == "https://saves.example.com");
        CHECK(ss::server_text("https://saves.example.com") == "saves.example.com:443");
        CHECK(ss::server_text("https://saves.example.com:8443/") == "saves.example.com:8443");
        CHECK(ss::server_from_text("http://a-b.c") == "http://a-b.c");
        CHECK(ss::server_from_text("").empty());
        CHECK(ss::server_from_text("a..b").empty());
        CHECK(ss::server_from_text("-a.b").empty());
        CHECK(ss::server_from_text("a.b:").empty());
        CHECK(ss::server_from_text("a.b:70000").empty());
        CHECK(ss::server_from_text("a.b:8x").empty());
        CHECK(ss::server_from_text("a_b.c").empty());
        CHECK(ss::server_from_text(".a").empty());
        {
            ss::Keyboard k;
            k.r = 1; k.c = 0;                         // q
            CHECK(k.press() == ss::Keyboard::Typed && k.text == "q");
            k.move(0, -1); CHECK(k.c == 9);           // wraps to p
            k.move(1, 0); CHECK(k.r == 2 && k.c == 9); // '-'
            k.move(1, 0); CHECK(k.r == 3 && k.c == 8); // ':' (row is shorter)
            k.press(); CHECK(k.text == "q:");
            k.move(1, 0); CHECK(k.on_action() && k.c == 2); // 保存
            CHECK(k.press() == ss::Keyboard::Save);
            k.c = 0; CHECK(k.press() == ss::Keyboard::Backspace && k.text == "q");
            k.c = 1; CHECK(k.press() == ss::Keyboard::Clear && k.text.empty());
            k.move(1, 0); CHECK(k.r == 0);            // wraps to the digits
            for (int i = 0; i < 100; i++) k.type('a');
            CHECK((int)k.text.size() == ss::Keyboard::kMax);
        }
        auto e = ss::make_server_editor("");
        CHECK(ss::server_url(e) == "http://192.168.1.2:8080");
        e = ss::make_server_editor("http://10.0.0.5:9000");
        CHECK(ss::server_url(e) == "http://10.0.0.5:9000" && ss::server_valid(e));
        e.cur = 0; e.move(-1); CHECK(e.cur == 0); e.move(1); e.move(1); CHECK(e.cur == 2);
        e.cur = 3; e.change(1); e.change(1); CHECK(e.f[3].v == 7);
        e.f[3].v = 255; e.change(1); CHECK(e.f[3].v == 0);        // wrap up
        e.change(-1); CHECK(e.f[3].v == 255);                     // wrap down
        e.cur = 4; e.f[4].v = 65535; e.change(1); CHECK(e.f[4].v == 1);
        for (int i = 0; i < 10; i++) e.move(1); CHECK(e.cur == 4);
        e.f[0].v = 0; CHECK(!ss::server_valid(e));
        CHECK(ss::server_url(ss::make_server_editor("http://1.2.3.4")) == "http://1.2.3.4:80");
        CHECK(ss::server_url(ss::make_server_editor("http://300.1.1.1:5")) == "http://192.168.1.2:8080");
        CHECK(ss::cmd_config_server("http://1.2.3.4:80") == "config server http://1.2.3.4:80");
        CHECK(ss::cmd_pair("http://1.2.3.4:80", "004217") == "pair http://1.2.3.4:80 004217");
    }
    {
        auto c = ss::make_code_editor(); CHECK(ss::code_string(c) == "000000");
        c.cur = 5; c.change(-1); c.move(-1); c.change(1); CHECK(ss::code_string(c) == "000019");
    }
    {
        auto pr = ss::device_presets("My Switch");
        CHECK(pr[0] == "My-Switch" && pr.size() == 5);
        auto e = ss::make_device_editor(pr, "Switch-OLED-3");
        CHECK(pr[e.f[0].v] == "Switch-OLED" && e.f[1].v == 3 && ss::device_name(e, pr) == "Switch-OLED-3");
        e.cur = 1; e.f[1].v = 9; e.change(1); CHECK(ss::device_name(e, pr) == "Switch-OLED");
        auto pr2 = ss::device_presets(""); auto e2 = ss::make_device_editor(pr2, "custom");
        CHECK(pr2.back() == "custom" && ss::device_name(e2, pr2) == "custom");
        CHECK(ss::device_name_valid("a-b") && !ss::device_name_valid("") && !ss::device_name_valid("a/b") && !ss::device_name_valid(std::string(33, 'x')));
        CHECK(ss::cmd_config_device("Switch-2") == "config device Switch-2");
        CHECK(ss::cmd_config_bool("enabled", false) == "config enabled 0" && ss::cmd_config_bool("relaunch", true) == "config relaunch 1");
        CHECK(ss::relaunch_supported(17, 0, 1) && ss::relaunch_supported(16, 1, 0) && !ss::relaunch_supported(18, 0, 0) && !ss::relaunch_supported(23, 0, 0));
        CHECK(std::string(ss::relaunch_value(17, true)) == "开" && std::string(ss::relaunch_value(17, false)) == "关" && std::string(ss::relaunch_value(23, true)) == "不支持");
        CHECK(std::string(ss::relaunch_note(23)) == "当前固件不支持自动重开，更新后请手动打开游戏" && std::string(ss::relaunch_note(17)) != ss::relaunch_note(23));
        CHECK(ss::idle_next(300) == 900 && ss::idle_next(3600) == 300 && ss::idle_next(77) == 300);
        CHECK(ss::cmd_config_idle(1800) == "config idle_interval 1800" && ss::idle_label(900) == "15 分钟");
    }

    if (fails) { std::cerr << fails << " failure(s)\n"; return 1; }
    std::cout << "all model tests passed\n";
    return 0;
}
