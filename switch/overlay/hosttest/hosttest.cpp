// Host test harness for the SaveSquirrel overlay.
//
// Compiles source/main.cpp UNCHANGED (it is #included below, so its anonymous-namespace pages and globals are
// reachable) against the mock libultrahand in include/tesla.hpp, under AddressSanitizer + UBSan, and drives it with
// scripted input frames and a changing status.json / history.json in a temp "sdmc".
//
//   hosttest scenarios            deterministic scenarios (asserts on drawn text, commands, focus, page flow)
//   hosttest fuzz [seed] [frames] seeded random input + random status/history mutations
//   hosttest all [seed] [frames]  both
//
// How the real code is wired to the host without editing it:
//  * SS_DIR is overridden on the command line to a relative path; the harness chdir()s into a fresh temp dir.
//  * std::chrono::steady_clock/system_clock are #defined (only while main.cpp is compiled) to fake clocks that the
//    harness advances 16 ms per frame, so the 1 s status poll, the 15 s pair/test spinner, the 20 s history timeout
//    and the toast are exercised deterministically and fast.
//  * `private`/`protected` are NOT touched; the harness only uses public/observable behaviour.
//
// What it does not model: see the header comment of include/tesla.hpp (touch, scrolling, threads, themes ...).
#include "tesla.hpp"

#include <dirent.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <ctime>
#include <filesystem>
#include <map>
#include <random>
#include <regex>
#include <set>
#include <sstream>
#include <string>
#include <vector>

#include "model.hpp"

u32 g_mock_hosver = 17u << 16;
int g_mock_tz_hours = 8;
long long g_mock_now_ns = 100ll * 1000000000ll;
static const long long kEpochMs = 1767225600000ll; // 2026-01-01T00:00:00Z

namespace std::chrono { // host-only fake clocks; see header comment
struct ss_fake_steady {
    using rep = long long; using period = std::nano; using duration = std::chrono::nanoseconds;
    using time_point = std::chrono::time_point<ss_fake_steady>;
    static constexpr bool is_steady = true;
    static time_point now() noexcept { return time_point(duration(::g_mock_now_ns)); }
};
struct ss_fake_system {
    using rep = long long; using period = std::nano; using duration = std::chrono::nanoseconds;
    using time_point = std::chrono::time_point<ss_fake_system>;
    static constexpr bool is_steady = false;
    static time_point now() noexcept { return time_point(duration(::g_mock_now_ns + 1767225600000ll * 1000000ll)); }
};
} // namespace std::chrono
#define steady_clock ss_fake_steady
#define system_clock ss_fake_system
#ifdef HOSTTEST_OPEN_PRIVATES // debugging aid only: lets the harness print page-private state
#define private public
#endif
#define main ss_overlay_main
#include "../source/main.cpp" // <-- the real overlay, unmodified
#undef main
#undef private
#undef steady_clock
#undef system_clock

// ====================================================================================================
// harness
// ====================================================================================================
namespace {

using tsl::elm::Element;
using tsl::elm::ListItem;

int g_fails = 0;
std::string g_scenario;

void fail(int line, const std::string &msg) {
    g_fails++;
    fprintf(stderr, "  FAIL [%s] line %d: %s\n", g_scenario.c_str(), line, msg.c_str());
}
#define CHECK(c) do { if (!(c)) fail(__LINE__, #c); } while (0)
#define CHECK_MSG(c, m) do { if (!(c)) fail(__LINE__, std::string(#c) + " :: " + (m)); } while (0)
#define CHECK_EQ(a, b) do { auto _a = (a); auto _b = (b); if (!(_a == _b)) { std::ostringstream _o; _o << #a " == " #b " (got '" << _a << "', want '" << _b << "')"; fail(__LINE__, _o.str()); } } while (0)

const char *UID = "0123456789abcdef0123456789abcdef";
const char *UID2 = "fedcba9876543210fedcba9876543210";

// ---- tiny json writer for status.json / history.json ----------------------------------------------------
std::string jesc(const std::string &s) {
    std::string o;
    for (unsigned char c : s) {
        if (c == '"') o += "\\\"";
        else if (c == '\\') o += "\\\\";
        else if (c == '\n') o += "\\n";
        else if (c < 0x20) { char b[8]; snprintf(b, sizeof b, "\\u%04x", c); o += b; }
        else o += (char)c;
    }
    return o;
}
struct SaveSpec {
    std::string uid = UID, title, title_name, nickname = "Wilson", status = "synced", remote_device = "switch-lite", error, pd = "ask", pu = "ask";
    int64_t base_rev = 1, remote_rev = 1;
};
struct OpSpec { std::string state = "idle", error; int64_t latency = -1; };
struct StatusSpec {
    bool configured = true, auth_error = false, online = true, paused = false, token_set = false, enabled = true, relaunch = true, has_pair = false, has_test = false;
    std::string server, device = "switch-oled", device_default = "My Switch";
    int64_t idle = 300;
    OpSpec pair, test;
    std::vector<SaveSpec> saves;
};
std::string status_json(const StatusSpec &s, int64_t updated /* <0: omit */) {
    std::ostringstream o;
    o << "{\"version\":2";
    if (updated >= 0) o << ",\"updated\":" << updated;
    o << ",\"time\":" << (kEpochMs / 1000 + g_mock_now_ns / 1000000000ll) << ",\"online\":" << (s.online ? "true" : "false")
      << ",\"paused\":" << (s.paused ? "true" : "false") << ",\"enabled\":" << (s.enabled ? "true" : "false")
      << ",\"configured\":" << (s.configured ? "true" : "false") << ",\"auth_error\":" << (s.auth_error ? "true" : "false")
      << ",\"server\":\"" << jesc(s.server) << "\",\"device\":\"" << jesc(s.device) << "\",\"device_default\":\"" << jesc(s.device_default) << "\""
      << ",\"last_refresh\":" << (kEpochMs / 1000) << ",\"last_error\":\"\""
      << ",\"config\":{\"server\":\"" << jesc(s.server) << "\",\"device\":\"" << jesc(s.device) << "\",\"enabled\":" << (s.enabled ? "true" : "false")
      << ",\"relaunch\":" << (s.relaunch ? "true" : "false") << ",\"token_set\":" << (s.token_set ? "true" : "false") << ",\"idle_interval\":" << s.idle << "}";
    auto op = [&](const char *k, const OpSpec &p) { o << ",\"" << k << "\":{\"state\":\"" << p.state << "\",\"error\":\"" << jesc(p.error) << "\",\"at\":" << (kEpochMs / 1000) << ",\"latency_ms\":" << p.latency << "}"; };
    if (s.has_pair) op("pair", s.pair);
    if (s.has_test) op("test", s.test);
    o << ",\"users\":[],\"saves\":[";
    for (size_t i = 0; i < s.saves.size(); i++) {
        const auto &v = s.saves[i];
        o << (i ? "," : "") << "{\"uid\":\"" << v.uid << "\",\"title\":\"" << jesc(v.title) << "\",\"title_name\":\"" << jesc(v.title_name) << "\",\"nickname\":\"" << jesc(v.nickname)
          << "\",\"profile\":\"wilson\",\"status\":\"" << jesc(v.status) << "\",\"base_rev\":" << v.base_rev << ",\"remote_rev\":" << v.remote_rev
          << ",\"remote_device\":\"" << jesc(v.remote_device) << "\",\"remote_saved_at\":" << (kEpochMs / 1000 - 3600) << ",\"last_sync\":" << (kEpochMs / 1000 - 7200)
          << ",\"scan_at\":0,\"error\":\"" << jesc(v.error) << "\",\"policy_down\":\"" << v.pd << "\",\"policy_up\":\"" << v.pu << "\",\"cached\":false}";
    }
    o << "]}";
    return o.str();
}

std::string sdpath(const char *leaf) { return std::string(SS_DIR) + "/" + leaf; }
void write_file_raw(const std::string &p, const std::string &text) {
    FILE *f = fopen(p.c_str(), "wb");
    if (!f) { perror(p.c_str()); abort(); }
    fwrite(text.data(), 1, text.size(), f);
    fclose(f);
    struct timeval tv[2];
    tv[0].tv_sec = tv[1].tv_sec = (time_t)(kEpochMs / 1000 + g_mock_now_ns / 1000000000ll);
    tv[0].tv_usec = tv[1].tv_usec = 0;
    utimes(p.c_str(), tv);
}
void write_atomic(const std::string &p, const std::string &text) { // what the sysmodule does: tmp + rename
    write_file_raw(p + ".tmp", text);
    rename((p + ".tmp").c_str(), p.c_str());
}
int64_t sys_ms() { return kEpochMs + g_mock_now_ns / 1000000ll; }

// ---- the simulator ---------------------------------------------------------------------------------------
struct Counters {
    long unfocusedAfterBack = 0, frames = 0, keyFrames = 0, statusWrites = 0, historyWrites = 0, relaunches = 0, cmdsSeen = 0, timeJumps = 0, closes = 0;
    long statusKinds[8] = {0};
    std::map<std::string, long> pageFrames;
    size_t maxStack = 0;
} g_cnt;

class Sim {
public:
    std::unique_ptr<tsl::Overlay> ov;
    std::vector<std::string> sent; // commands written by the overlay, drained after every frame
    std::string last_history_uid, last_history_title;
    bool closed = false;
    std::regex grammar{
        "^(sync|pause|resume|test|unpair"
        "|(upload|download|keep_local|use_server|history) [0-9a-f]{32} [0-9a-zA-Z_-]+"
        "|restore [0-9a-f]{32} [0-9a-zA-Z_-]+ [0-9]+"
        "|policy [0-9a-f]{32} [0-9a-zA-Z_-]+ (ask|always|never) (ask|always|never)"
        "|config server http://[a-z0-9.-]{1,253}(:[0-9]{1,5})?"
        "|config device [^ \\t\\n/]{1,32}"
        "|config (enabled|relaunch) [01]"
        "|config idle_interval (300|900|1800|3600)"
        "|pair [^ \\t\\n]+ [0-9]{6})$"};

    void fresh_sd() {
        std::filesystem::remove_all("hostsd");
        std::filesystem::create_directories(SS_DIR);
    }
    void reset_globals() { // what a process restart does to main.cpp's file-scope state
        g_store = decltype(g_store){};
        g_pairPending = Pending{};
        g_testPending = Pending{};
        g_toastUntil = {};
        g_nav = nullptr;
        g_lastSendOk = true;
        g_tz = 0;
    }
    void launch() {
        if (ov) shutdown();
        reset_globals();
        ov = std::make_unique<SaveSyncOverlay>();
        ov->begin();
        closed = false;
        held_ = 0;
    }
    void shutdown() { if (ov) { ov->end(); ov.reset(); } }
    void relaunch() { g_cnt.relaunches++; launch(); }
    ~Sim() { shutdown(); }

    // ---- frames
    void frame(u64 down = 0, u64 held = 0) {
        if (!ov || closed) return;
        ov->loop();                    // UP:16397: update() + draw() ...
        ov->handleInput(down, held);   // ... then input (UP:16401)
        if (ov->top() == topSeen_) framesOnTop++; else { topSeen_ = ov->top(); framesOnTop = 0; }
        g_mock_now_ns += 16000000ll;
        g_cnt.frames++;
        if (down | held) g_cnt.keyFrames++;
        if (ov->stackEmpty() || ov->shouldClose()) { closed = true; g_cnt.closes++; return; }
        g_cnt.maxStack = std::max(g_cnt.maxStack, ov->stackSize());
        g_cnt.pageFrames[page()]++;
        drain();
        invariants();
    }
    void idle(int n = 1) { for (int i = 0; i < n; i++) frame(0, 0); }
    void settle() { idle(75); } // > 1 s poll + a few frames
    void tap(u64 k, int gap = 2) { frame(k, k); idle(gap); }
    void hold(u64 k, int n) { frame(k, k); for (int i = 1; i < n; i++) frame(0, k); idle(2); }
    void advance_s(double s) { g_mock_now_ns += (long long)(s * 1e9); g_cnt.timeJumps++; }

    // ---- observation
    std::vector<tsl::gfx::Drawn> &drawn() { return tsl::gfx::Renderer::get().frame; }
    std::string screen() { std::string o; for (auto &d : drawn()) o += d.text + "\n"; return o; }
    bool shows(const std::string &s) { return screen().find(s) != std::string::npos; }
    int count_shows(const std::string &s) { int n = 0; for (auto &d : drawn()) if (d.text == s) n++; return n; }
    std::string joined_size(float size) { std::string o; for (auto &d : drawn()) if (d.size == size) o += d.text; return o; }
    tsl::Gui *gui() { return ov ? ov->top() : nullptr; }
    std::string page() {
        tsl::Gui *g = gui();
        if (!g) return "none";
        if (dynamic_cast<MainPage *>(g)) return "Main";
        if (dynamic_cast<SettingsPage *>(g)) return "Settings";
        if (dynamic_cast<EditorPage *>(g)) return "Editor";
        if (dynamic_cast<GamePage *>(g)) return "Game";
        if (dynamic_cast<HistoryPage *>(g)) return "History";
        if (dynamic_cast<ConfirmPage *>(g)) return "Confirm";
        if (dynamic_cast<ConfirmCmdPage *>(g)) return "ConfirmCmd";
        if (dynamic_cast<ServerChoicePage *>(g)) return "ServerChoice";
        if (dynamic_cast<KeyboardPage *>(g)) return "Keyboard";
        return "?";
    }
    Element *focus() { return gui() ? gui()->getFocusedElement() : nullptr; }
    std::string focus_text() { auto *li = dynamic_cast<ListItem *>(focus()); return li ? li->getText() : std::string(); }
    std::vector<ListItem *> list_items() {
        std::vector<ListItem *> v;
        if (!gui() || !gui()->getTopElement()) return v;
        std::vector<Element *> all;
        gui()->getTopElement()->collect(all);
        for (auto *e : all) if (auto *li = dynamic_cast<ListItem *>(e)) v.push_back(li);
        return v;
    }
    ListItem *item(const std::string &prefix) {
        for (auto *li : list_items()) if (li->getText().rfind(prefix, 0) == 0) return li;
        return nullptr;
    }
    std::string value_of(const std::string &prefix) { auto *li = item(prefix); return li ? li->getValue() : "<missing>"; }
    bool goto_item(const std::string &prefix) { // D-pad Down until the focused row's label starts with prefix
        for (int i = 0; i < 60; i++) {
            if (focus_text().rfind(prefix, 0) == 0) return true;
            tap(HidNpadButton_Down);
        }
        return false;
    }
    bool press_item(const std::string &prefix) {
        if (!goto_item(prefix)) { fail(__LINE__, "item not reachable: " + prefix + " on page " + page()); return false; }
        tap(HidNpadButton_A);
        return true;
    }
    std::vector<std::string> take_cmds() { auto v = sent; sent.clear(); return v; }

    // ---- status / history files
    void write_status(const StatusSpec &s, bool with_updated = true) {
        last_status_ = s;
        write_atomic(sdpath("status.json"), status_json(s, with_updated ? (updated_ = std::max(updated_ + 1, sys_ms())) : -1));
        g_cnt.statusWrites++;
    }
    StatusSpec &cur() { return last_status_; }
    void rewrite() { write_status(last_status_); }
    void write_history(const std::string &uid, const std::string &title, const std::vector<std::tuple<int, std::string, std::string>> &revs, int64_t updated = -2) {
        std::ostringstream o;
        o << "{\"uid\":\"" << uid << "\",\"title\":\"" << title << "\",\"profile\":\"wilson\",\"updated\":" << (updated == -2 ? sys_ms() : updated) << ",\"history\":[";
        for (size_t i = 0; i < revs.size(); i++)
            o << (i ? "," : "") << "{\"rev\":" << std::get<0>(revs[i]) << ",\"size\":" << 123456 * (i + 1) << ",\"saved_at\":" << (kEpochMs / 1000 - 1000 * (int)i)
              << ",\"uploaded_at\":0,\"device\":\"" << std::get<1>(revs[i]) << "\",\"note\":\"" << std::get<2>(revs[i]) << "\",\"content\":\"ab\"}";
        o << "]}";
        write_atomic(sdpath("history.json"), o.str());
        g_cnt.historyWrites++;
    }

    int framesOnTop = 0; // frames the current top Gui has been on top (UI needs a few frames to settle after a page change)
private:
    tsl::Gui *topSeen_ = nullptr;
    u64 held_ = 0;
    int64_t updated_ = 0;
    StatusSpec last_status_;

    void drain() { // read + delete every cmd file; validate name, content, no leftover tmp
        std::string dir = std::string(SS_DIR) + "/cmd";
        DIR *d = opendir(dir.c_str());
        if (!d) return;
        std::vector<std::string> names;
        while (auto *e = readdir(d)) if (e->d_name[0] != '.') names.push_back(e->d_name);
        closedir(d);
        std::sort(names.begin(), names.end(), [](const std::string &a, const std::string &b) { return a.size() != b.size() ? a.size() < b.size() : a < b; });
        for (auto &n : names) {
            std::string p = dir + "/" + n, text;
            CHECK_MSG(n.size() > 4 && n.substr(n.size() - 4) == ".cmd" && std::all_of(n.begin(), n.end() - 4, ::isdigit), "bad cmd file name " + n);
            read_file(p.c_str(), text);
            remove(p.c_str());
            CHECK_MSG(!text.empty() && text.back() == '\n' && std::count(text.begin(), text.end(), '\n') == 1, "cmd file not exactly one line: " + text);
            if (!text.empty() && text.back() == '\n') text.pop_back();
            CHECK_MSG(std::regex_match(text, grammar), "command does not match the sysmodule grammar: " + text);
            sent.push_back(text);
            g_cnt.cmdsSeen++;
            if (text.rfind("history ", 0) == 0) {
                std::istringstream is(text);
                std::string v;
                is >> v >> last_history_uid >> last_history_title;
            }
        }
    }

    // Structural invariants checked after EVERY frame (catches stale pointers even when ASan has nothing to flag).
    void invariants() {
        for (tsl::Gui *g : ov->guis()) {
            Element *f = g->getFocusedElement();
            if (!f) continue;
            std::vector<Element *> all;
            if (g->getTopElement()) g->getTopElement()->collect(all);
            CHECK_MSG(std::find(all.begin(), all.end(), f) != all.end(), "Gui focus points at an element that is no longer in its tree (page " + page() + ")");
            CHECK_MSG(f->isFocused(), "focused element does not have the focused flag");
        }
    }
};

// ---- fixtures ---------------------------------------------------------------------------------------------
SaveSpec mk(const char *title, const char *name, const char *status, const char *uid = UID) {
    SaveSpec s; s.uid = uid; s.title = title; s.title_name = name; s.status = status; return s;
}
StatusSpec configured_status() {
    StatusSpec s;
    s.server = "http://192.168.0.50:8080";
    s.token_set = true;
    s.saves = {mk("0100f2c0115b6000", "塞尔达传说 王国之泪", "synced"), mk("0100000000010000", "", "conflict"), mk("01006f8002326000", "Animal Crossing", "cloud_only")};
    return s;
}

// ====================================================================================================
// scenarios
// ====================================================================================================
void sc_first_run_and_pairing(Sim &s) {
    s.launch();
    s.settle();
    CHECK_EQ(s.page(), "Main");
    CHECK(s.shows("未找到 status.json"));
    CHECK(s.shows("请确认 SaveSquirrel 系统模块已启动"));
    CHECK_EQ(s.focus_text(), "设置");

    // sysmodule starts, device not configured yet
    StatusSpec st; st.configured = false; st.server = ""; st.device = "";
    s.write_status(st);
    s.settle();
    CHECK(s.shows("未配置 → 设置"));
    CHECK_EQ(s.value_of("设置"), "未配置");
    CHECK_EQ(s.focus_text(), "设置"); // focus survived the rebuild (re-requested after the list was refilled)
    CHECK(s.shows("暂无存档"));

    s.press_item("设置");
    CHECK_EQ(s.page(), "Settings");
    s.idle(3);
    CHECK_EQ(s.value_of("服务器"), "未设置");
    // pair before a server is set -> message, no editor
    s.press_item("配对");
    CHECK_EQ(s.page(), "Settings");
    CHECK_EQ(s.value_of("配对"), "请先设置服务器");

    // ---- server editor: the separator display bug ("..:") and the exact command
    s.press_item("服务器");
    CHECK_EQ(s.page(), "ServerChoice");
    s.press_item("数字输入");
    CHECK_EQ(s.page(), "Editor");
    s.idle(2);
    CHECK_EQ(s.joined_size(30), "192.168.1.2:8080");
    s.tap(HidNpadButton_Right); s.tap(HidNpadButton_Right);
    s.tap(HidNpadButton_Down);                       // 1 -> 0
    s.tap(HidNpadButton_Right);
    for (int i = 0; i < 48; i++) s.tap(HidNpadButton_Up, 1); // 2 -> 50
    s.idle(2);
    CHECK_EQ(s.joined_size(30), "192.168.0.50:8080");
    CHECK(s.shows("http://192.168.0.50:8080"));      // preview line
    // long hold on the port field: auto-repeat must change the value and stay in range
    s.tap(HidNpadButton_Right);
    s.hold(HidNpadButton_Up, 150);
    CHECK(s.joined_size(30) != "192.168.0.50:8080");
    s.hold(HidNpadButton_Down, 150);
    for (int i = 0; i < 400 && s.joined_size(30) != "192.168.0.50:8080"; i++) s.tap(HidNpadButton_Down, 0); // walk back (wraps)
    CHECK_EQ(s.joined_size(30), "192.168.0.50:8080");
    s.take_cmds();
    s.tap(HidNpadButton_A);
    CHECK_EQ(s.page(), "Settings");
    auto c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "config server http://192.168.0.50:8080");
    CHECK(s.shows("命令已发送"));

    // sysmodule applies the config
    st.server = "http://192.168.0.50:8080";
    s.write_status(st);
    s.settle();
    CHECK_EQ(s.value_of("服务器"), "http://192.168.0.50:8080");

    // ---- keyboard: host name, prefilled from the current server; B cancels without a command
    s.press_item("服务器");
    s.press_item("键盘输入");
    CHECK_EQ(s.page(), "Keyboard");
    s.idle(2);
    CHECK(s.shows("http://192.168.0.50:8080"));
    s.take_cmds();
    s.tap(HidNpadButton_B);
    s.idle(2);
    CHECK(s.take_cmds().empty());
    s.tap(HidNpadButton_B);
    s.idle(2);
    CHECK_EQ(s.page(), "Settings");
    s.press_item("服务器");
    s.press_item("键盘输入");
    s.idle(2);
    s.tap(HidNpadButton_X);                          // clear
    s.idle(1);
    CHECK(s.shows("http://"));
    s.tap(HidNpadButton_Plus);                       // empty: refused, stays
    s.idle(2);
    CHECK_EQ(s.page(), "Keyboard");
    CHECK(s.shows("地址格式不正确"));
    for (int i = 0; i < 3; i++) s.tap(HidNpadButton_Down);
    for (int i = 0; i < 5; i++) s.tap(HidNpadButton_Right);
    s.tap(HidNpadButton_A);                          // n
    s.tap(HidNpadButton_Up);
    for (int i = 0; i < 6; i++) s.tap(HidNpadButton_Left);
    s.tap(HidNpadButton_A);                          // a
    s.tap(HidNpadButton_Right);
    s.tap(HidNpadButton_A);                          // s
    s.tap(HidNpadButton_Y); s.tap(HidNpadButton_A);  // backspace + s again
    s.idle(2);
    CHECK(s.shows("http://nas"));
    s.tap(HidNpadButton_Plus);
    s.idle(3);
    CHECK_EQ(s.page(), "Settings");
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "config server http://nas");
    // back to the IP server for the rest of the scenario
    st.server = "http://192.168.0.50:8080";
    s.write_status(st);
    s.settle();

    // ---- pair editor
    s.press_item("配对");
    CHECK_EQ(s.page(), "Editor");
    s.idle(2);
    CHECK_EQ(s.joined_size(30), "000000");
    for (int d = 1; d <= 6; d++) { for (int i = 0; i < d; i++) s.tap(HidNpadButton_Up, 1); if (d < 6) s.tap(HidNpadButton_Right); }
    CHECK_EQ(s.joined_size(30), "123456");
    CHECK(s.shows("http://192.168.0.50:8080  码 123456"));
    s.tap(HidNpadButton_A);
    CHECK_EQ(s.page(), "Settings");
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "pair http://192.168.0.50:8080 123456");
    s.idle(3);
    CHECK_EQ(s.value_of("配对"), "配对中…");
    st.has_pair = true; st.pair.state = "working";
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("配对"), "配对中…");
    st.pair.state = "ok"; st.token_set = true; st.configured = true;
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("配对"), "已配对");
    // error result
    st.pair.state = "error"; st.pair.error = "bad code";
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("配对"), "失败: bad code");

    // back to main: banner gone
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Main");
    s.settle();
    CHECK(!s.shows("未配置"));
    CHECK_EQ(s.value_of("设置"), ">");
    s.tap(HidNpadButton_B);
    CHECK(s.closed); // B on the root page closes the overlay
}

void sc_auth_error(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    st.auth_error = true;
    s.write_status(st);
    s.settle();
    CHECK(s.shows("需要重新配对 → 设置"));
    CHECK_EQ(s.value_of("设置"), "需要重新配对");
    st.auth_error = false;
    s.write_status(st);
    s.settle();
    CHECK(!s.shows("需要重新配对"));
    CHECK_EQ(s.value_of("设置"), ">");
    CHECK(s.focus() != nullptr);
}

void sc_saves_list_churn(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    s.write_status(st);
    s.settle();
    CHECK_EQ(s.item("塞尔达传说") != nullptr, true);
    CHECK_EQ(s.value_of("塞尔达传说"), "已同步");
    CHECK_EQ(s.value_of("0100000000010000"), "冲突");
    CHECK_EQ(s.value_of("Animal Crossing"), "仅云端");
    CHECK(s.shows("存档 (3)"));
    int rows = 0; for (auto *li : s.list_items()) if (li->getText().find(" · Wilson") != std::string::npos) rows++;
    CHECK_EQ(rows, 3);

    // focus a save row, then change the set of saves under the focus: THE original crash scenario
    CHECK(s.goto_item("Animal Crossing"));
    for (int round = 0; round < 6; round++) {
        st.saves.erase(st.saves.begin() + (round % st.saves.size()));
        char nt[24]; snprintf(nt, sizeof nt, "0100aaaaaaaaa%03d", round);
        st.saves.push_back(mk(nt, round % 2 ? "新游戏" : "", "pending_upload"));
        st.saves.back().title_name += round % 2 ? std::to_string(round) : "";
        s.write_status(st);
        for (int i = 0; i < 70; i++) s.frame(0, 0); // runs the rebuild; focus must heal without any key press
        s.idle(5);
        CHECK(s.focus() != nullptr);
        CHECK_EQ(s.focus_text(), "设置");
        CHECK(s.goto_item(st.saves.back().title_name.empty() ? st.saves.back().title : st.saves.back().title_name));
    }
    // press A right after the rebuild (same frames as the status poll)
    st.saves.pop_back();
    s.write_status(st);
    for (int i = 0; i < 61; i++) s.frame(0, 0);
    s.frame(HidNpadButton_A, HidNpadButton_A);
    s.idle(5);

    // in-place update (no structural change): labels change, focus pointer stays
    if (s.page() != "Main") s.tap(HidNpadButton_B);
    st = configured_status();
    s.write_status(st);
    s.settle();
    CHECK(s.goto_item("Animal Crossing"));
    Element *f = s.focus();
    st.saves[0].status = "update_available";
    s.write_status(st);
    s.settle();
    CHECK_EQ(s.value_of("塞尔达传说"), "云端有更新");
    CHECK(s.focus() == f);

    // all saves disappear, then the file disappears
    if (s.page() != "Main") { s.tap(HidNpadButton_B); }
    st.saves.clear();
    s.write_status(st); s.settle();
    CHECK(s.shows("暂无存档 (等待系统模块扫描)"));
    CHECK(s.focus() != nullptr);
    remove(sdpath("status.json").c_str());
    s.settle();
    CHECK(s.shows("未找到 status.json"));
    CHECK(s.shows("请确认 SaveSquirrel 系统模块已启动"));
    // truncated (mid-write) file keeps the previous document ... here there is none, so still "missing"-like
    write_file_raw(sdpath("status.json"), "{\"version\":2,\"saves\":[{\"uid\":");
    s.settle();
    // pause / resume / sync buttons
    st = configured_status();
    s.write_status(st); s.settle();
    s.take_cmds();
    s.press_item("立即同步");
    s.press_item("暂停同步");
    st.paused = true; s.write_status(st); s.settle();
    CHECK(s.shows("已暂停"));
    s.press_item("恢复同步");
    auto c = s.take_cmds();
    CHECK(c.size() == 3 && c[0] == "sync" && c[1] == "pause" && c[2] == "resume");
}

void sc_game_page(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    s.write_status(st);
    s.settle();
    CHECK(s.press_item("0100000000010000"));
    CHECK_EQ(s.page(), "Game");
    s.idle(3);
    CHECK(s.shows("冲突: 本机与云端都有改动"));
    CHECK(s.item("保留本机") && s.item("使用云端"));
    CHECK(s.shows("状态"));
    s.take_cmds();
    s.press_item("启动时下载");
    CHECK_EQ(s.value_of("启动时下载"), "总是");
    s.press_item("退出时上传");
    CHECK_EQ(s.value_of("退出时上传"), "总是");
    s.press_item("退出时上传");
    s.press_item("上传本机存档");
    s.press_item("下载云端存档");
    s.press_item("保留本机");
    s.press_item("使用云端");
    auto c = s.take_cmds();
    std::string T = "0100000000010000";
    std::vector<std::string> want = {
        std::string("policy ") + UID + " " + T + " always ask", std::string("policy ") + UID + " " + T + " always always",
        std::string("policy ") + UID + " " + T + " always never", std::string("upload ") + UID + " " + T, std::string("download ") + UID + " " + T,
        std::string("keep_local ") + UID + " " + T, std::string("use_server ") + UID + " " + T};
    CHECK_EQ(c.size(), want.size());
    for (size_t i = 0; i < c.size() && i < want.size(); i++) CHECK_EQ(c[i], want[i]);

    // conflict resolved on the other side while we are looking: the page is rebuilt under the focused item
    CHECK(s.goto_item("使用云端"));
    st.saves[1].status = "synced";
    s.write_status(st);
    for (int i = 0; i < 75; i++) s.frame(0, 0);
    CHECK(!s.item("使用云端"));
    CHECK(!s.shows("冲突: 本机与云端都有改动"));
    CHECK(s.focus() != nullptr);
    // server side policy change is adopted
    st.saves[1].pd = "never";
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("启动时下载"), "从不");
    // conflict again, rebuilt again; focused row is one that disappears
    st.saves[1].status = "conflict";
    s.write_status(st); s.settle();
    CHECK(s.goto_item("使用云端"));
    st.saves[1].status = "synced";
    s.write_status(st); s.settle();
    CHECK(s.focus() != nullptr);
    // the save vanishes from the status list while the page is open
    st.saves.erase(st.saves.begin() + 1);
    s.write_status(st); s.settle();
    CHECK(s.shows("存档已不在状态列表中"));
    s.take_cmds();
    s.press_item("上传本机存档");
    CHECK_EQ(s.take_cmds().size(), (size_t)1);
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Main");
}

void sc_history_and_restore(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    s.write_status(st);
    s.settle();
    CHECK(s.press_item("塞尔达传说"));
    CHECK_EQ(s.page(), "Game");
    s.take_cmds();
    CHECK(s.press_item("历史版本"));
    CHECK_EQ(s.page(), "History");
    s.idle(3);
    CHECK(s.shows("正在向服务器请求历史版本"));
    auto c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == std::string("history ") + UID + " 0100f2c0115b6000");
    // stale answers are ignored: wrong title, and an older "updated"
    s.write_history(UID, "0100000000010000", {{1, "x", ""}});
    s.idle(40);
    CHECK(s.shows("正在向服务器请求历史版本"));
    s.write_history(UID, "0100f2c0115b6000", {{1, "x", ""}}, sys_ms() - 60000);
    s.idle(40);
    CHECK(s.shows("正在向服务器请求历史版本"));
    // real answer
    s.write_history(UID, "0100f2c0115b6000", {{5, "switch-lite", "forced"}, {4, "switch-oled", ""}, {3, "switch-oled", ""}});
    s.idle(40);
    CHECK(!s.shows("正在向服务器请求历史版本"));
    CHECK(s.item("r5") && s.item("r4") && s.item("r3"));
    CHECK(s.item("r5")->getText().find("[forced]") != std::string::npos);
    CHECK_EQ(s.focus_text().substr(0, 2), "r5");
    // an update arrives while we look (rebuild under the focused row)
    CHECK(s.goto_item("r4"));
    s.write_history(UID, "0100f2c0115b6000", {{6, "switch-oled", ""}, {5, "switch-lite", ""}});
    s.idle(5);
    // (history is only re-read while Waiting; rows stay) -> restore r4
    s.tap(HidNpadButton_A);
    CHECK_EQ(s.page(), "Confirm");
    s.idle(2);
    CHECK(s.shows("确认恢复") && s.shows("版本 r4 · switch-oled"));
    s.take_cmds();
    s.tap(HidNpadButton_A); // first row = 确认恢复
    CHECK_EQ(s.page(), "History");
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == std::string("restore ") + UID + " 0100f2c0115b6000 4");
    // open again and cancel
    s.tap(HidNpadButton_A);
    CHECK_EQ(s.page(), "Confirm");
    s.press_item("取消");
    CHECK_EQ(s.page(), "History");
    CHECK(s.take_cmds().empty());
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Game");
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Main");

    // timeout path + empty history
    CHECK(s.press_item("塞尔达传说"));
    CHECK(s.press_item("历史版本"));
    s.idle(10);
    s.advance_s(21);
    s.idle(80);
    CHECK(s.shows("超时: 未收到历史"));
    s.tap(HidNpadButton_B);
    CHECK(s.press_item("历史版本"));
    s.idle(3);
    std::string t = s.last_history_title;
    s.write_history(UID, t, {});
    s.idle(40);
    CHECK(s.shows("云端没有历史版本"));
    s.take_cmds();
}

void sc_settings_toggles(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    s.write_status(st);
    s.settle();
    s.press_item("设置");
    CHECK_EQ(s.page(), "Settings");
    s.idle(3);
    CHECK_EQ(s.value_of("启用同步"), "开");
    CHECK_EQ(s.value_of("游戏更新后自动重开"), "开");
    CHECK_EQ(s.value_of("空闲检查间隔"), "5 分钟");
    CHECK_EQ(s.value_of("设备名称"), "switch-oled");
    CHECK_EQ(s.value_of("配对"), "已配对");
    s.take_cmds();
    s.press_item("启用同步");
    s.press_item("游戏更新后自动重开");
    s.press_item("空闲检查间隔");
    auto c = s.take_cmds();
    CHECK(c.size() == 3 && c[0] == "config enabled 0" && c[1] == "config relaunch 0" && c[2] == "config idle_interval 900");
    st.enabled = false; st.relaunch = false; st.idle = 900;
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("启用同步"), "关");
    CHECK_EQ(s.value_of("游戏更新后自动重开"), "关");
    CHECK_EQ(s.value_of("空闲检查间隔"), "15 分钟");
    // firmware >= 18: relaunch unsupported, no command
    g_mock_hosver = 18u << 16;
    s.tap(HidNpadButton_B);
    s.press_item("设置");
    s.idle(3);
    CHECK_EQ(s.value_of("游戏更新后自动重开"), "不支持");
    s.press_item("游戏更新后自动重开");
    CHECK(s.take_cmds().empty());
    CHECK(s.shows("当前固件不支持自动重开"));
    g_mock_hosver = 17u << 16;

    // test connection: spinner, result, timeout
    s.press_item("测试连接");
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "test");
    s.idle(3);
    CHECK_EQ(s.value_of("测试连接"), "测试中…");
    st.has_test = true; st.test.state = "ok"; st.test.latency = 12;
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("测试连接"), "成功 12 ms");
    s.press_item("测试连接");
    s.idle(3);
    CHECK_EQ(s.value_of("测试连接"), "测试中…");
    s.advance_s(16);
    s.idle(70);
    CHECK_EQ(s.value_of("测试连接"), "成功 12 ms"); // pending gave up after 15 s, falls back to last result
    st.test.state = "error"; st.test.error = "timeout";
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of("测试连接"), "失败: timeout");
    s.take_cmds();

    // device editor
    s.press_item("设备名称");
    CHECK_EQ(s.page(), "Editor");
    s.idle(2);
    CHECK_EQ(s.joined_size(30), "switch-oled #0");
    s.tap(HidNpadButton_Right);
    s.tap(HidNpadButton_Up);
    CHECK_EQ(s.joined_size(30), "switch-oled #1");
    s.tap(HidNpadButton_Left);
    s.tap(HidNpadButton_Down); // preset index 5 -> 4 ("Switch-2")
    CHECK_EQ(s.joined_size(30), "Switch-2 #1");
    s.tap(HidNpadButton_A);
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "config device Switch-2-1");
    CHECK_EQ(s.page(), "Settings");

    // invalid server (first octet 0) is refused and the editor stays; B discards (back to the chooser, B again)
    s.press_item("服务器");
    s.press_item("数字输入");
    for (int i = 0; i < 64; i++) s.tap(HidNpadButton_Up, 1); // 192 + 64 = 256 -> wraps to 0
    CHECK_EQ(s.joined_size(30).substr(0, 2), "0.");
    s.tap(HidNpadButton_A);
    CHECK_EQ(s.page(), "Editor");
    CHECK(s.take_cmds().empty());
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "ServerChoice");
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Settings");
    CHECK(s.take_cmds().empty());

    // unpair confirm: cancel, then confirm
    s.press_item("取消配对");
    CHECK_EQ(s.page(), "ConfirmCmd");
    s.idle(2);
    CHECK(s.shows("清除本机令牌"));
    s.press_item("取消");
    CHECK_EQ(s.page(), "Settings");
    CHECK(s.take_cmds().empty());
    s.press_item("取消配对");
    s.press_item("确认取消配对");
    CHECK_EQ(s.page(), "Settings");
    c = s.take_cmds();
    CHECK(c.size() == 1 && c[0] == "unpair");
    // B from a confirm page also returns
    s.press_item("取消配对");
    s.tap(HidNpadButton_B);
    CHECK_EQ(s.page(), "Settings");
}

void sc_status_file_edge_cases(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    s.write_status(st); s.settle();
    CHECK(s.shows("存档 (3)"));
    // half-written file keeps the old document
    write_file_raw(sdpath("status.json"), status_json(st, sys_ms() + 5).substr(0, 120));
    s.settle();
    CHECK(s.shows("存档 (3)"));
    // same "updated" again with different content is ignored by design; a newer one is taken
    st.saves.pop_back();
    s.write_status(st); s.settle();
    CHECK(s.shows("存档 (2)"));
    // no "updated" field: file stamp decides
    s.write_status(st, false); s.settle();
    st.saves.pop_back();
    g_mock_now_ns += 3000000000ll; // different mtime second
    s.write_status(st, false); s.settle();
    CHECK(s.shows("存档 (1)"));
    // weird content: very long name, quotes, emoji
    st.saves[0].title_name = std::string(300, 'x') + "\"\\ 🎮 \n 测试";
    s.write_status(st); s.settle();
    s.idle(5);
    // garbage numbers / unknown status
    st.saves[0].status = "something_new";
    st.saves[0].base_rev = 9223372036854775807ll;
    s.write_status(st); s.settle();
    CHECK_EQ(s.value_of(st.saves[0].title_name.substr(0, 10)), "未知");
}

// The late-poll duplicate: a page whose rebuild runs twice before one draw (createUI + the first update()) gets every row
// added twice, because List::clear() does not drop items that are still pending (UP:7588 vs 7762).
void sc_double_rebuild_before_draw(Sim &s) {
    s.launch();
    StatusSpec st = configured_status();
    st.saves[1].status = "synced";
    s.write_status(st); s.settle();
    CHECK(s.goto_item("0100000000010000"));
    s.frame(HidNpadButton_A, HidNpadButton_A); // navigation is queued and runs at the start of the next update()
    s.frame();                                 // GamePage::createUI built the non-conflict layout
    CHECK_EQ(s.page(), "Game");
    st.saves[1].status = "conflict";
    s.write_status(st);
    g_store.next = {}; // the poll lands exactly in the first frame of the new page
    s.idle(6);
    int up = 0, keep = 0;
    for (auto *li : s.list_items()) { if (li->getText() == "上传本机存档") up++; if (li->getText() == "保留本机") keep++; }
    CHECK_EQ(up, 1);
    CHECK_EQ(keep, 1);
}

// Gui::goBack() from inside a click listener destroys the Gui (and the listener) synchronously.
void sc_navigation_depth(Sim &s) {
    s.launch();
    s.write_status(configured_status());
    s.settle();
    for (int round = 0; round < 3; round++) {
        CHECK(s.press_item("塞尔达传说"));
        CHECK(s.press_item("历史版本"));
        CHECK_EQ(s.page(), "History");
        s.write_history(UID, "0100f2c0115b6000", {{2, "a", ""}, {1, "b", ""}});
        s.idle(40);
        s.tap(HidNpadButton_A);          // -> Confirm
        s.press_item("确认恢复");        // goBack inside the click listener
        s.tap(HidNpadButton_B);          // History -> Game
        s.tap(HidNpadButton_B);          // Game -> Main
        CHECK_EQ(s.page(), "Main");
        s.tap(HidNpadButton_Down);
    }
    // directional keys and A mixed with B in one frame
    s.frame(HidNpadButton_A | HidNpadButton_B, HidNpadButton_A | HidNpadButton_B);
    s.idle(3);
    // L / R jump
    s.hold(HidNpadButton_R, 3);
    s.hold(HidNpadButton_L, 3);
    s.take_cmds();
}

// ====================================================================================================
// fuzz
// ====================================================================================================
struct Fuzzer {
    Sim &s;
    std::mt19937_64 rng;
    StatusSpec st = configured_status();
    u64 holdKeys = 0;
    int holdLeft = 0;
    long lastStructural = 0;
    std::vector<u64> plan; // queued key taps that walk to a random row and press A (gets the fuzz past the first two pages)
    int planGap = 0;
    void make_plan() {
        auto items = s.list_items();
        Element *f = s.focus();
        if (items.empty() || !f) return;
        size_t fi = 0;
        for (size_t i = 0; i < items.size(); i++) if (items[i] == f) fi = i;
        size_t ti = r(items.size()), n = items.size();
        for (size_t k = 0; k < (ti + n - fi) % n; k++) plan.push_back(HidNpadButton_Down);
        plan.push_back(chance(85) ? HidNpadButton_A : HidNpadButton_B);
    }
    explicit Fuzzer(Sim &sim, uint64_t seed) : s(sim), rng(seed) {}
    uint64_t r(uint64_t n) { return rng() % n; }
    bool chance(int pct) { return (int)r(100) < pct; }

    void mutate_status() {
        int n = 1 + (int)r(3);
        static const char *states[] = {"synced", "pending_upload", "update_available", "conflict", "locked", "blocked", "error", "cloud_only", "weird"};
        static const char *titles[] = {"0100f2c0115b6000", "0100000000010000", "01006f8002326000", "0100aaaaaaaaa000", "0100bbbbbbbbb000", "0100ccccccccc000"};
        static const char *names[] = {"塞尔达传说 王国之泪", "", "Animal Crossing", "新游戏 with a very very long title that does not fit the row at all, really", "Q\"uote\\d", "🎮"};
        static const char *pol[] = {"ask", "always", "never", "ask"};
        while (n--) {
            switch (r(14)) {
            case 0: st.configured = !st.configured; break;
            case 1: st.auth_error = !st.auth_error; break;
            case 2: st.paused = !st.paused; break;
            case 3: st.online = !st.online; break;
            case 4: // add / remove / shuffle saves
                if (st.saves.size() < 6 && chance(60)) { SaveSpec v = mk(titles[r(6)], names[r(6)], states[r(9)], chance(80) ? UID : UID2); v.nickname = chance(50) ? "Wilson" : ""; st.saves.push_back(v); }
                else if (!st.saves.empty()) st.saves.erase(st.saves.begin() + r(st.saves.size()));
                break;
            case 5: std::shuffle(st.saves.begin(), st.saves.end(), rng); break;
            case 6: if (!st.saves.empty()) st.saves[r(st.saves.size())].status = states[r(9)]; break;
            case 7: if (!st.saves.empty()) { auto &v = st.saves[r(st.saves.size())]; v.pd = pol[r(4)]; v.pu = pol[r(4)]; } break;
            case 8: st.server = chance(30) ? "" : chance(80) ? "http://192.168." + std::to_string(r(256)) + "." + std::to_string(r(256)) + ":" + std::to_string(1 + r(65535)) : "https://nas.example/x"; break;
            case 9: st.device = chance(20) ? "" : chance(70) ? "switch-oled" : "A B\tC/long-name-" + std::string(r(40), 'z'); break;
            case 10: { static const char *ps[] = {"idle", "working", "ok", "error", "??"}; st.has_pair = chance(80); st.pair.state = ps[r(5)]; st.pair.error = chance(50) ? "bad code" : ""; } break;
            case 11: { static const char *ps[] = {"idle", "working", "ok", "error"}; st.has_test = chance(80); st.test.state = ps[r(4)]; st.test.latency = chance(70) ? (int64_t)r(900) : -1; st.test.error = chance(50) ? "timeout" : ""; } break;
            case 12: st.enabled = chance(50); st.relaunch = chance(50); st.token_set = chance(50); st.idle = chance(70) ? std::vector<int64_t>{300, 900, 1800, 3600}[r(4)] : (int64_t)r(100000); break;
            case 13: st.device_default = chance(50) ? "" : "My Switch"; break;
            }
        }
    }
    void write_status_fuzz() {
        long kind;
        std::string text = status_json(st, sys_ms() + (long long)s.sent.size() + (long long)g_cnt.statusWrites);
        switch (kind = (long)r(100)) {
        default: // 0..79 normal, atomic
            s.write_status(st); kind = 0; break;
        case 80: case 81: case 82: case 83: case 84: // truncated mid-write
            write_file_raw(sdpath("status.json"), text.substr(0, r(text.size() + 1))); g_cnt.statusWrites++; kind = 1; break;
        case 85: case 86: case 87: case 88: { // corrupted bytes
            int flips = 1 + (int)r(4);
            while (flips--) { size_t p = r(text.size()); int op = (int)r(3); if (op == 0) text[p] = (char)r(256); else if (op == 1) text.erase(p, 1 + r(5)); else text.insert(p, std::string(1 + r(3), "{}[]\":,\\0-9e."[r(14)])); if (text.empty()) text = "x"; }
            write_file_raw(sdpath("status.json"), text); g_cnt.statusWrites++; kind = 2; break; }
        case 89: case 90: case 91: remove(sdpath("status.json").c_str()); kind = 3; break;
        case 92: case 93: case 94: s.write_status(st, false); kind = 4; break; // without "updated"
        case 95: case 96: write_file_raw(sdpath("status.json"), r(2) ? "" : "not json at all \xff\xfe"); g_cnt.statusWrites++; kind = 5; break;
        case 97: case 98: case 99: write_atomic(sdpath("status.json"), std::string(r(3) ? "[]" : "{\"saves\":5,\"config\":[],\"pair\":3,\"updated\":\"x\"}")); g_cnt.statusWrites++; kind = 6; break;
        }
        g_cnt.statusKinds[kind]++;
        lastStructural = g_cnt.frames;
    }
    void write_history_fuzz() {
        std::string uid = s.last_history_uid.empty() ? std::string(UID) : s.last_history_uid, title = s.last_history_title.empty() ? "0100f2c0115b6000" : s.last_history_title;
        if (chance(15)) uid = UID2;
        if (chance(10)) title = "0100deadbeef0000";
        std::vector<std::tuple<int, std::string, std::string>> revs;
        int n = (int)r(7);
        for (int i = 0; i < n; i++) revs.emplace_back(n - i + (int)r(3), chance(50) ? "switch-oled" : "switch-lite-with-a-long-name", chance(30) ? "forced" : "");
        int64_t upd = chance(75) ? -2 : sys_ms() - (int64_t)r(100000);
        if (chance(5)) write_file_raw(sdpath("history.json"), "{\"history\":[{\"rev\":");
        else s.write_history(uid, title, revs, upd);
    }
    // stuff that must hold whenever the UI has had time to settle
    void consistency() {
        if (s.closed || g_cnt.frames - lastStructural < 120 || holdLeft > 0 || s.framesOnTop < 4) return;
        std::string pg = s.page();
        auto items = s.list_items();
        // After goBack() upstream keeps isNavigatingBackwards=true until a D-pad key is pressed; a list rebuild in that
        // state leaves the page without a highlighted row until then (UP:13828 vs 13838). Not checked, only counted.
        const bool focusMustExist = !tsl::Overlay::isNavigatingBackwards;
        if (!focusMustExist && !s.focus()) g_cnt.unfocusedAfterBack++;
        if (pg == "Main") {
            const auto &d = g_store.doc;
            int rows = 0;
            for (auto *li : items) if (dynamic_cast<ColorItem *>(li)) rows++;
            std::string dbg;
            if (rows != (int)d.saves.size()) {
                for (auto &sv : d.saves) dbg += " [" + sv.uid.substr(0, 4) + "/" + sv.title + "]";
                dbg += " rows:";
                for (auto *li : items) if (dynamic_cast<ColorItem *>(li)) dbg += " <" + li->getText() + ">";
#ifdef HOSTTEST_OPEN_PRIVATES
                if (auto *mp = dynamic_cast<MainPage *>(s.gui())) dbg += " m_gen=" + std::to_string(mp->m_gen) + " store.gen=" + std::to_string(g_store.gen) + " m_sig=" + mp->m_sig + " m_items=" + std::to_string(mp->m_items.size());
#endif
            }
            CHECK_MSG(rows == (int)d.saves.size(), "Main page rows " + std::to_string(rows) + " != saves " + std::to_string(d.saves.size()) + dbg);
            CHECK_MSG(!focusMustExist || s.focus() != nullptr, "Main page without focus after settling (stack=" + std::to_string(s.ov->stackSize()) + " navBack=" + std::to_string(tsl::Overlay::isNavigatingBackwards) + " frame=" + std::to_string(g_cnt.frames) + " items=" + std::to_string(items.size()) + ")");
        }
        if (pg == "Game") {
            std::map<std::string, int> seen;
            for (auto *li : items) seen[li->getText()]++;
            for (auto &kv : seen) CHECK_MSG(kv.second == 1, "duplicate row '" + kv.first + "' on GamePage");
            CHECK_MSG(!focusMustExist || s.focus() != nullptr, "Game page without focus after settling");
        }
        if (pg == "Settings") CHECK_MSG(!focusMustExist || s.focus() != nullptr, "Settings page without focus after settling (stack=" + std::to_string(s.ov->stackSize()) + " frame=" + std::to_string(g_cnt.frames) + " items=" + std::to_string(items.size()) + ")");
    }

    void run(long frames) {
        s.fresh_sd();
        s.launch();
        s.write_status(st);
        for (long i = 0; i < frames; i++) {
            if (s.closed) { s.relaunch(); holdLeft = 0; holdKeys = 0; }
            // input
            u64 down = 0, held = 0;
            if (holdLeft > 0) { held = holdKeys; holdLeft--; if (!holdLeft) { holdKeys = 0; } }
            else if (!plan.empty()) {
                if (--planGap <= 0) { down = held = plan.front(); plan.erase(plan.begin()); planGap = 2 + (int)r(3); }
            }
            else if (s.page() != "Editor" && chance(10)) make_plan();
            else if (chance(12)) {
                static const u64 keys[] = {HidNpadButton_Down, HidNpadButton_Down, HidNpadButton_Down, HidNpadButton_Up, HidNpadButton_Up, HidNpadButton_A, HidNpadButton_A, HidNpadButton_A,
                                           HidNpadButton_B, HidNpadButton_Left, HidNpadButton_Right, HidNpadButton_X, HidNpadButton_Y, HidNpadButton_L, HidNpadButton_R,
                                           HidNpadButton_ZL, HidNpadButton_ZR, HidNpadButton_Plus, HidNpadButton_Minus, HidNpadButton_StickLDown, HidNpadButton_StickRUp};
                u64 k = keys[r(sizeof keys / sizeof *keys)];
                if (chance(6)) k |= keys[r(sizeof keys / sizeof *keys)]; // chords (A+B, Up+Down, ...)
                down = held = k;
                if (chance(25)) { holdKeys = k; holdLeft = 2 + (int)r(130); }
            }
            // world changes
            if (chance(3)) { mutate_status(); write_status_fuzz(); }
            if ((s.page() == "History" && chance(6)) || chance(1)) write_history_fuzz();
            if (chance(1)) { // time jump: spinner/timeouts/toast
                s.advance_s(chance(50) ? 0.2 + (double)r(3000) / 1000.0 : 5 + (double)r(40));
            }
            if (chance(1)) g_mock_hosver = (chance(50) ? 17u : chance(50) ? 18u : 21u) << 16;
            if (chance(1)) g_mock_tz_hours = (int)r(25) - 12;
            s.frame(down, held);
            if (down || held) {} // key frames counted in Sim::frame
            consistency();
        }
        s.sent.clear();
    }
};

void banner(const char *n) { g_scenario = n; fprintf(stderr, "[scenario] %s\n", n); }

} // namespace

int main(int argc, char **argv) {
    std::string mode = argc > 1 ? argv[1] : "all";
    uint64_t seed = argc > 2 ? strtoull(argv[2], nullptr, 10) : 1;
    long frames = argc > 3 ? atol(argv[3]) : 20000;

    char tmpl[] = "/tmp/ss_hosttest.XXXXXX";
    if (!mkdtemp(tmpl)) { perror("mkdtemp"); return 2; }
    if (chdir(tmpl) != 0) { perror("chdir"); return 2; }
    struct Cleanup { std::string d; ~Cleanup() { std::filesystem::remove_all(d); } } cleanup{tmpl};

    Sim sim;
    if (mode == "scenarios" || mode == "all") {
        struct { const char *name; void (*fn)(Sim &); } list[] = {
            {"first run, server+pair editors, separator text, commands", sc_first_run_and_pairing},
            {"auth_error banner", sc_auth_error},
            {"saves list appears/changes/disappears under focus", sc_saves_list_churn},
            {"game page: policies, upload/download, conflict rebuild", sc_game_page},
            {"history, restore confirm, timeout", sc_history_and_restore},
            {"settings toggles, test connection, device editor, unpair", sc_settings_toggles},
            {"status.json edge cases (half-written, no updated, odd values)", sc_status_file_edge_cases},
            {"double rebuild before first draw (duplicate rows)", sc_double_rebuild_before_draw},
            {"navigation depth, goBack inside click listener, chords", sc_navigation_depth},
        };
        for (auto &sc : list) {
            banner(sc.name);
            int before = g_fails;
            sim.fresh_sd();
            sc.fn(sim);
            sim.shutdown();
            fprintf(stderr, "  %s\n", g_fails == before ? "ok" : "FAILED");
        }
    }
    if (mode == "fuzz" || mode == "all") {
        g_scenario = "fuzz seed " + std::to_string(seed);
        fprintf(stderr, "[fuzz] seed %llu, %ld frames\n", (unsigned long long)seed, frames);
        Fuzzer fz(sim, seed);
        fz.run(frames);
        sim.shutdown();
        fprintf(stderr, "[fuzz] frames=%ld keyFrames=%ld statusWrites=%ld (normal=%ld truncated=%ld corrupt=%ld deleted=%ld noUpdated=%ld junk=%ld shape=%ld) historyWrites=%ld "
                        "relaunches=%ld closes=%ld timeJumps=%ld cmds=%ld maxStack=%zu listClears=%ld itemsAdded=%ld itemsFreed=%ld\n",
                g_cnt.frames, g_cnt.keyFrames, g_cnt.statusWrites, g_cnt.statusKinds[0], g_cnt.statusKinds[1], g_cnt.statusKinds[2], g_cnt.statusKinds[3], g_cnt.statusKinds[4],
                g_cnt.statusKinds[5], g_cnt.statusKinds[6], g_cnt.historyWrites, g_cnt.relaunches, g_cnt.closes, g_cnt.timeJumps, g_cnt.cmdsSeen, g_cnt.maxStack,
                tsl::elm::g_stat_clearItems, tsl::elm::g_stat_itemsAdded, tsl::elm::g_stat_itemsFreed);
        fprintf(stderr, "[fuzz] frames spent without a highlighted row after goBack (known upstream behaviour): %ld\n", g_cnt.unfocusedAfterBack);
        fprintf(stderr, "[fuzz] frames per page:");
        for (auto &kv : g_cnt.pageFrames) fprintf(stderr, " %s=%ld", kv.first.c_str(), kv.second);
        fprintf(stderr, "\n");
    }
    fprintf(stderr, g_fails ? "RESULT: %d FAILURE(S)\n" : "RESULT: all passed (%d failures)\n", g_fails);
    return g_fails ? 1 : 0;
}
