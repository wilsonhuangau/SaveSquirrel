// Pure logic of the SaveSquirrel overlay (no libnx / libtesla): status.json + history.json parsing,
// state labels, policy cycling, command-line formatting, time/size formatting. Host-testable.
#pragma once
#include <cstdint>
#include <cstdio>
#include <string>
#include <cstdlib>
#include <vector>
#include <algorithm>

#include "json.hpp"

namespace ss {

#ifndef SS_DIR
#define SS_DIR "sdmc:/config/SaveSquirrel"
#endif

struct SaveEntry {
    std::string uid, title, title_name, nickname, profile, status;
    std::string remote_device, error, policy_down = "ask", policy_up = "ask";
    int64_t base_rev = 0, remote_rev = 0, remote_saved_at = 0, last_sync = 0, scan_at = 0;
    bool cached = false;
    std::string name() const { return title_name.empty() ? title : title_name; }
};

struct OpState {            // pair / test result block
    std::string state = "idle"; // idle | working | ok | error
    std::string error;
    int64_t at = 0, latency_ms = -1;
    bool operator==(const OpState &o) const { return state == o.state && error == o.error && at == o.at && latency_ms == o.latency_ms; }
    bool operator!=(const OpState &o) const { return !(*this == o); }
};

// Auto relaunch after an update (nsdevLaunchApplicationForDevelop) only works on firmware <= 17.x; HOS 18.0.0+ rejects it.
inline bool relaunch_supported(uint32_t major, uint32_t /*minor*/ = 0, uint32_t /*micro*/ = 0) { return major < 18; }
inline const char *relaunch_value(uint32_t major, bool on) { return relaunch_supported(major) ? (on ? "开" : "关") : "不支持"; }
inline const char *relaunch_note(uint32_t major) {
    return relaunch_supported(major) ? "自动重开仅固件 ≤17.0.1 有效" : "当前固件不支持自动重开，更新后请手动打开游戏";
}

struct ConfigInfo {
    std::string server, device;
    bool enabled = true, relaunch = true, token_set = false;
    int64_t idle_interval = 300;
};

struct StatusDoc {
    bool configured = true;   // absent (old core) -> assume configured
    bool auth_error = false;
    ConfigInfo config;
    std::string device_default; // console name (top level or config.device_default), may be empty
    OpState pair, test;
    bool valid = false;
    int64_t version = 0, time = 0, last_refresh = 0;
    int64_t updated = -1; // unix ms, strictly increasing per write; -1 if absent
    bool online = false, paused = false, enabled = true;
    std::string server, device, last_error;
    std::vector<SaveEntry> saves;
};

struct Revision {
    int64_t rev = 0, size = 0, saved_at = 0, uploaded_at = 0;
    std::string device, note, content;
};

struct HistoryDoc {
    bool valid = false;
    std::string uid, title, profile;
    int64_t updated = -1; // "updated" (unix ms) written by the core, else -1
    std::vector<Revision> revs; // newest revision first
};

inline bool parse_status(const std::string &text, StatusDoc &out) {
    out = StatusDoc();
    json::Value v;
    if (!json::parse(text, v) || v.type != json::Value::Object) return false;
    out.version = v.num("version");
    if (v.get("updated")) out.updated = v.num("updated", -1);
    out.time = v.num("time");
    out.last_refresh = v.num("last_refresh");
    out.online = v.boolean("online");
    out.paused = v.boolean("paused");
    out.enabled = v.boolean("enabled", true);
    out.server = v.str("server");
    out.device = v.str("device");
    out.last_error = v.str("last_error");
    if (const json::Value *c = v.get("configured")) out.configured = c->type != json::Value::Bool || c->b;
    out.auth_error = v.boolean("auth_error");
    out.device_default = v.str("device_default");
    if (const json::Value *c = v.get("config"); c && c->type == json::Value::Object) {
        out.config.server = c->str("server");
        out.config.device = c->str("device");
        out.config.enabled = c->boolean("enabled", true);
        out.config.relaunch = c->boolean("relaunch", true);
        out.config.token_set = c->boolean("token_set");
        out.config.idle_interval = c->num("idle_interval", 300);
        if (out.device_default.empty()) out.device_default = c->str("device_default");
    }
    auto op = [&](const char *key, OpState &o) {
        const json::Value *b = v.get(key);
        if (!b || b->type != json::Value::Object) return;
        o.state = b->str("state", "idle");
        o.error = b->str("error");
        o.at = b->num("at");
        o.latency_ms = b->num("latency_ms", -1);
    };
    op("pair", out.pair);
    op("test", out.test);
    if (out.config.server.empty()) out.config.server = out.server;
    if (out.config.device.empty()) out.config.device = out.device;
    for (const auto &s : v.arr("saves")) {
        SaveEntry e;
        e.uid = s.str("uid");
        e.title = s.str("title");
        if (e.uid.empty() || e.title.empty()) continue;
        e.title_name = s.str("title_name");
        e.nickname = s.str("nickname");
        e.profile = s.str("profile");
        e.status = s.str("status");
        e.base_rev = s.num("base_rev");
        e.remote_rev = s.num("remote_rev");
        e.remote_device = s.str("remote_device");
        e.remote_saved_at = s.num("remote_saved_at");
        e.last_sync = s.num("last_sync");
        e.scan_at = s.num("scan_at");
        e.error = s.str("error");
        e.policy_down = s.str("policy_down", "ask");
        e.policy_up = s.str("policy_up", "ask");
        e.cached = s.boolean("cached");
        out.saves.push_back(std::move(e));
    }
    out.valid = true;
    return true;
}

inline bool parse_history(const std::string &text, HistoryDoc &out) {
    out = HistoryDoc();
    json::Value v;
    if (!json::parse(text, v) || v.type != json::Value::Object) return false;
    out.uid = v.str("uid");
    out.title = v.str("title");
    out.profile = v.str("profile");
    if (v.get("updated")) out.updated = v.num("updated", -1);
    for (const auto &h : v.arr("history")) {
        Revision r;
        r.rev = h.num("rev");
        r.size = h.num("size");
        r.saved_at = h.num("saved_at");
        r.uploaded_at = h.num("uploaded_at");
        r.device = h.str("device");
        r.note = h.str("note");
        r.content = h.str("content");
        out.revs.push_back(std::move(r));
    }
    std::stable_sort(out.revs.begin(), out.revs.end(), [](const Revision &a, const Revision &b) { return a.rev > b.rev; });
    out.valid = true;
    return true;
}

// Freshness = belongs to (uid,title) AND ("updated" (unix ms) >= sent_at_ms, or, if absent, the file
// stamp changed since before the request).
struct FileStamp {
    int64_t mtime = 0, size = -1;
    bool operator==(const FileStamp &o) const { return mtime == o.mtime && size == o.size; }
    bool operator!=(const FileStamp &o) const { return !(*this == o); }
};
inline bool history_fresh(const HistoryDoc &h, const std::string &uid, const std::string &title,
                          const FileStamp &before, const FileStamp &now, int64_t sent_at_ms) {
    if (!h.valid || h.uid != uid || h.title != title) return false;
    if (h.updated >= 0) return h.updated >= sent_at_ms;
    return now != before;
}

// ---- state label / colour -----------------------------------------------------------------------
struct StateInfo {
    const char *label;
    uint8_t r, g, b; // 4-bit channels (0..15)
};

inline StateInfo state_info(const std::string &st) {
    if (st == "synced") return {"已同步", 0x2, 0xE, 0x4};
    if (st == "pending_upload") return {"待上传", 0xF, 0xB, 0x2};
    if (st == "update_available") return {"云端有更新", 0x4, 0xB, 0xF};
    if (st == "conflict") return {"冲突", 0xF, 0x4, 0x4};
    if (st == "locked") return {"游戏中(其他设备)", 0xC, 0x7, 0xF};
    if (st == "blocked") return {"已锁定", 0xF, 0x7, 0x2};
    if (st == "error") return {"错误", 0xF, 0x3, 0x3};
    if (st == "cloud_only") return {"仅云端", 0x8, 0xC, 0xE};
    return {"未知", 0x9, 0x9, 0x9};
}

// ---- policy -------------------------------------------------------------------------------------
inline std::string policy_next(const std::string &p) {
    if (p == "ask") return "always";
    if (p == "always") return "never";
    return "ask";
}
inline const char *policy_label(const std::string &p) {
    if (p == "always") return "总是";
    if (p == "never") return "从不";
    return "询问";
}

// ---- commands -----------------------------------------------------------------------------------
inline std::string cmd_simple(const char *verb) { return verb; }
inline std::string cmd_save(const char *verb, const std::string &uid, const std::string &title) {
    return std::string(verb) + " " + uid + " " + title;
}
inline std::string cmd_restore(const std::string &uid, const std::string &title, int64_t rev) {
    return cmd_save("restore", uid, title) + " " + std::to_string(rev);
}
inline std::string cmd_policy(const std::string &uid, const std::string &title, const std::string &down, const std::string &up) {
    return cmd_save("policy", uid, title) + " " + down + " " + up;
}
inline std::string cmd_file_name(int64_t unix_ms) { return std::to_string(unix_ms) + ".cmd"; }
inline std::string cmd_file_content(const std::string &line) { return line + "\n"; }

// ---- formatting ---------------------------------------------------------------------------------
inline void civil_from_days(int64_t z, int &y, int &m, int &d) {
    z += 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    int64_t doe = z - era * 146097;
    int64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    int64_t yy = yoe + era * 400;
    int64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    int64_t mp = (5 * doy + 2) / 153;
    d = (int)(doy - (153 * mp + 2) / 5 + 1);
    m = (int)(mp < 10 ? mp + 3 : mp - 9);
    y = (int)(yy + (m <= 2));
}
inline int64_t days_from_civil(int y, int m, int d) {
    y -= m <= 2;
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    int64_t yoe = y - era * 400;
    int64_t doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    int64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + doe - 719468;
}
// "YYYY-MM-DD HH:MM" for a unix timestamp shifted by tz_offset seconds; "-" when t <= 0.
inline std::string fmt_time(int64_t t, int64_t tz_offset = 0) {
    if (t <= 0) return "-";
    int64_t l = t + tz_offset;
    int64_t days = l >= 0 ? l / 86400 : -((-l + 86399) / 86400);
    int64_t sec = l - days * 86400;
    int y, m, d;
    civil_from_days(days, y, m, d);
    char buf[32];
    snprintf(buf, sizeof buf, "%04d-%02d-%02d %02d:%02d", y, m, d, (int)(sec / 3600), (int)(sec % 3600 / 60));
    return buf;
}
inline std::string fmt_size(int64_t n) {
    char buf[32];
    if (n < 1024) snprintf(buf, sizeof buf, "%lldB", (long long)n);
    else if (n < 1024 * 1024) snprintf(buf, sizeof buf, "%.1fKB", n / 1024.0);
    else snprintf(buf, sizeof buf, "%.1fMB", n / 1048576.0);
    return buf;
}

// Should a freshly read status.json replace the cached one? Uses "updated" when both have it.
inline bool status_is_newer(const StatusDoc &cur, const StatusDoc &nd) {
    if (!cur.valid) return true;
    if (cur.updated >= 0 && nd.updated >= 0) return nd.updated != cur.updated;
    return true; // no "updated": caller falls back to the file stamp
}

// ---- settings: numeric editor -------------------------------------------------------------------
struct EField { int v = 0, min = 0, max = 9, digits = 1; };

// D-pad editor: left/right moves between fields (clamped), up/down changes the value (wraps).
struct NumEditor {
    std::vector<EField> f;
    int cur = 0;
    void move(int d) { cur = std::max(0, std::min((int)f.size() - 1, cur + d)); }
    void change(int d) {
        if (f.empty()) return;
        EField &x = f[cur];
        int span = x.max - x.min + 1;
        int n = (x.v - x.min + d) % span;
        if (n < 0) n += span;
        x.v = x.min + n;
    }
};

// server editor: fields 0..3 = octets, 4 = port
inline NumEditor make_server_editor(const std::string &url) {
    NumEditor e;
    int a[4] = {192, 168, 1, 2}, port = 8080;
    int p0, p1, p2, p3, pp;
    if (sscanf(url.c_str(), "http://%d.%d.%d.%d:%d", &p0, &p1, &p2, &p3, &pp) == 5 ||
        (sscanf(url.c_str(), "http://%d.%d.%d.%d", &p0, &p1, &p2, &p3) == 4 && (pp = 80, true))) {
        if (p0 >= 0 && p0 <= 255 && p1 >= 0 && p1 <= 255 && p2 >= 0 && p2 <= 255 && p3 >= 0 && p3 <= 255 && pp >= 1 && pp <= 65535) {
            a[0] = p0; a[1] = p1; a[2] = p2; a[3] = p3; port = pp;
        }
    }
    for (int i = 0; i < 4; i++) e.f.push_back({a[i], 0, 255, 3});
    e.f.push_back({port, 1, 65535, 5});
    return e;
}
inline std::string server_url(const NumEditor &e) {
    char b[64];
    snprintf(b, sizeof b, "http://%d.%d.%d.%d:%d", e.f[0].v, e.f[1].v, e.f[2].v, e.f[3].v, e.f[4].v);
    return b;
}
inline bool server_valid(const NumEditor &e) {
    return e.f.size() == 5 && e.f[0].v >= 1 && e.f[0].v <= 255 && e.f[4].v >= 1 && e.f[4].v <= 65535;
}
inline NumEditor make_code_editor() {
    NumEditor e;
    for (int i = 0; i < 6; i++) e.f.push_back({0, 0, 9, 1});
    return e;
}
inline std::string code_string(const NumEditor &e) {
    std::string s;
    for (const auto &x : e.f) s += (char)('0' + x.v);
    return s;
}

// ---- settings: on-screen keyboard for the server address (host name or IP, optional :port) ----
// Rows of character keys, then one row of action keys. D-pad moves, A presses.
struct Keyboard {
    enum Action { Typed = 0, Backspace, Clear, Save, None };
    static constexpr int kMax = 80;
    std::vector<std::string> rows{"1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm.:"};
    std::vector<std::string> actions{"删除", "清空", "保存"};
    std::string text;
    int r = 0, c = 0;
    int nrows() const { return (int)rows.size() + 1; }
    int width(int row) const { return row < (int)rows.size() ? (int)rows[row].size() : (int)actions.size(); }
    void move(int dr, int dc) {
        if (dr) {
            int oldw = width(r);
            r = (r + dr + nrows()) % nrows();
            // keep the horizontal position proportional between rows of different widths
            c = std::min(width(r) - 1, (int)((c + 0.5) * width(r) / oldw));
        }
        if (dc) c = (c + dc + width(r)) % width(r);
    }
    bool on_action() const { return r == (int)rows.size(); }
    Action press() {
        if (on_action()) {
            if (c == 0) { backspace(); return Backspace; }
            if (c == 1) { text.clear(); return Clear; }
            return Save;
        }
        type(rows[r][c]);
        return Typed;
    }
    void type(char ch) { if ((int)text.size() < kMax) text += ch; }
    void backspace() { if (!text.empty()) text.pop_back(); }
};

// "http://host:port/" -> "host:port" (what the keyboard edits); "https://host" -> "host:443"
inline std::string server_text(const std::string &url) {
    std::string t = url;
    bool https = false;
    if (t.rfind("http://", 0) == 0) t = t.substr(7);
    else if (t.rfind("https://", 0) == 0) { t = t.substr(8); https = true; }
    while (!t.empty() && t.back() == '/') t.pop_back();
    if (https && t.find(':') == std::string::npos) t += ":443";
    for (char &ch : t) if (ch >= 'A' && ch <= 'Z') ch = (char)(ch - 'A' + 'a');
    return t;
}

// host[:port] -> "http://host[:port]", or "https://host" for port 443; "" when invalid (host: a-z 0-9 . -, labels 1-63, no edge '-'; port 1-65535)
inline std::string server_from_text(const std::string &text) {
    std::string t = server_text(text);
    std::string host = t, port;
    size_t colon = t.rfind(':');
    if (colon != std::string::npos) { host = t.substr(0, colon); port = t.substr(colon + 1); }
    if (host.empty() || host.size() > 253 || host.front() == '.' || host.back() == '.') return "";
    size_t start = 0;
    while (start <= host.size()) {
        size_t dot = host.find('.', start);
        std::string label = host.substr(start, dot == std::string::npos ? std::string::npos : dot - start);
        if (label.empty() || label.size() > 63 || label.front() == '-' || label.back() == '-') return "";
        for (char ch : label)
            if (!((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') || ch == '-')) return "";
        if (dot == std::string::npos) break;
        start = dot + 1;
    }
    if (colon != std::string::npos) {
        if (port.empty() || port.size() > 5) return "";
        for (char ch : port) if (ch < '0' || ch > '9') return "";
        int p = atoi(port.c_str());
        if (p < 1 || p > 65535) return "";
    }
    if (colon != std::string::npos && port == "443") return "https://" + host; // port 443 means TLS
    return "http://" + t;
}

// device name: field 0 = preset index, field 1 = suffix (0 = none, 1..9)
inline std::string sanitize_device_name(const std::string &n) { // command lines are whitespace-split
    std::string o;
    for (char c : n) o += (c == ' ' || c == '\t') ? '-' : c;
    return o;
}
inline std::vector<std::string> device_presets(const std::string &console_name) {
    std::vector<std::string> p;
    if (!console_name.empty()) p.push_back(sanitize_device_name(console_name));
    for (const char *x : {"Switch", "Switch-OLED", "Switch-Lite", "Switch-2"})
        if (std::find(p.begin(), p.end(), x) == p.end()) p.push_back(x);
    return p;
}
inline NumEditor make_device_editor(std::vector<std::string> &presets, const std::string &current) {
    std::string cur = sanitize_device_name(current);
    int suffix = 0;
    std::string base = cur;
    size_t dash = cur.rfind('-');
    if (dash != std::string::npos && cur.size() == dash + 2 && cur[dash + 1] >= '1' && cur[dash + 1] <= '9') {
        suffix = cur[dash + 1] - '0';
        base = cur.substr(0, dash);
    }
    int idx = -1;
    for (size_t i = 0; i < presets.size(); i++) if (presets[i] == base) idx = (int)i;
    if (idx < 0 && !base.empty()) { presets.push_back(base); idx = (int)presets.size() - 1; }
    if (idx < 0) idx = 0;
    NumEditor e;
    e.f.push_back({idx, 0, (int)presets.size() - 1, 1});
    e.f.push_back({suffix, 0, 9, 1});
    return e;
}
inline std::string device_name(const NumEditor &e, const std::vector<std::string> &presets) {
    std::string n = presets.empty() ? "switch" : presets[e.f[0].v];
    if (e.f[1].v > 0) n += "-" + std::to_string(e.f[1].v);
    return n;
}
inline bool device_name_valid(const std::string &n) {
    if (n.empty() || n.size() > 32) return false;
    for (unsigned char c : n) if (c < 0x20 || c == 0x7f || c == '/') return false;
    return true;
}

// idle interval cycle 5/15/30/60 min
inline int64_t idle_next(int64_t s) {
    static const int64_t v[] = {300, 900, 1800, 3600};
    for (int i = 0; i < 4; i++) if (s == v[i]) return v[(i + 1) % 4];
    return 300;
}
inline std::string idle_label(int64_t s) { return std::to_string(s / 60) + " 分钟"; }

// ---- settings: commands ---------------------------------------------------------------------------
inline std::string cmd_config_server(const std::string &url) { return "config server " + url; }
inline std::string cmd_config_device(const std::string &n) { return "config device " + n; }
inline std::string cmd_config_bool(const char *key, bool v) { return std::string("config ") + key + (v ? " 1" : " 0"); }
inline std::string cmd_config_idle(int64_t s) { return "config idle_interval " + std::to_string(s); }
inline std::string cmd_pair(const std::string &server, const std::string &code) { return "pair " + server + " " + code; }

// live state text for pair / test blocks; `pending` = command sent but no new result yet
inline std::string pair_text(const OpState &p, bool pending, bool token_set) {
    if (pending || p.state == "working") return "配对中…";
    if (p.state == "ok") return "已配对";
    if (p.state == "error") return "失败: " + (p.error.empty() ? std::string("未知") : p.error);
    return token_set ? "已配对" : "未配对";
}
inline std::string test_text(const OpState &t, bool pending) {
    if (pending || t.state == "working") return "测试中…";
    if (t.state == "ok") return t.latency_ms >= 0 ? "成功 " + std::to_string(t.latency_ms) + " ms" : std::string("成功");
    if (t.state == "error") return "失败: " + (t.error.empty() ? std::string("未知") : t.error);
    return "-";
}

} // namespace ss
