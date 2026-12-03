// NX Zoo update + crash report support for the SaveSquirrel overlay.
//
// Update: reads github.com/<owner>/SaveSquirrel/releases/latest, downloads SaveSquirrel.ovl and
// exefs.nsp (the sysmodule), checks each against the SHA-256 GitHub publishes for the asset, then
// replaces the installed files (the sysmodule part takes effect after a reboot).
// Crash reports: a new Atmosphère crash report for the sysmodule (program 420000000000535A) can be
// sent to the NX Zoo crash relay, which files it as a GitHub issue. Memory dumps are dropped.
//
// All network work runs on one worker thread; the UI polls state() each frame. TLS is always
// verified against the bundled Mozilla CA list (written to /config/SaveSquirrel/cacert.pem).
#pragma once
#include <curl/curl.h>
#include <dirent.h>
#include <mbedtls/sha256.h>
#include <switch.h>
#include <sys/stat.h>

#include <atomic>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>

#include "cacert_pem.hpp"
#include "json.hpp"

#ifndef NXZOO_GITHUB_OWNER
#define NXZOO_GITHUB_OWNER "wilsonhuangau"
#endif
#ifndef NXZOO_CRASH_ENDPOINT
#define NXZOO_CRASH_ENDPOINT "https://nxzoo-crash.wilsonhuangau.workers.dev/v1/report"
#endif

namespace nz {

inline constexpr const char *kRepo = "SaveSquirrel";
inline constexpr const char *kProgramId = "420000000000535A";
inline constexpr const char *kDir = "sdmc:/config/SaveSquirrel";
inline constexpr const char *kOvl = "sdmc:/switch/.overlays/SaveSquirrel.ovl";
inline constexpr const char *kNsp = "sdmc:/atmosphere/contents/420000000000535A/exefs.nsp";

enum class St { Idle, Checking, UpToDate, Available, Downloading, Installed, Uploading, Uploaded, Error };

struct State {
    St st = St::Idle;
    std::string text;    // shown next to 检查更新
    std::string tag;     // latest release tag
    std::string ovlUrl, ovlSha, nspUrl, nspSha;
    std::string crashFile;  // pending sysmodule crash report
    std::string crashText;  // shown next to 崩溃报告
    uint32_t gen = 0;
};

inline std::mutex &mu() { static std::mutex m; return m; }
inline State &raw() { static State s; return s; }
inline State state() { std::lock_guard<std::mutex> l(mu()); return raw(); }
template <class F> void edit(F f) { std::lock_guard<std::mutex> l(mu()); f(raw()); raw().gen++; }

inline std::atomic<bool> &busy() { static std::atomic<bool> b{false}; return b; }
inline std::thread *&worker() { static std::thread *t = nullptr; return t; }

// ------------------------------------------------------------ helpers

inline int cmpVersion(const std::string &a, const std::string &b) {
    auto parts = [](const std::string &s) {
        long v[3] = {0, 0, 0};
        size_t i = 0;
        while (i < s.size() && (s[i] < '0' || s[i] > '9')) i++;
        for (int k = 0; k < 3 && i < s.size(); k++) {
            while (i < s.size() && s[i] >= '0' && s[i] <= '9') v[k] = v[k] * 10 + (s[i++] - '0');
            if (i < s.size() && s[i] == '.') i++; else break;
        }
        return std::to_string(v[0] + 1000000) + std::to_string(v[1] + 1000000) + std::to_string(v[2] + 1000000);
    };
    std::string x = parts(a), y = parts(b);
    return x < y ? -1 : x > y ? 1 : 0;
}

inline std::string sha256File(const std::string &path) {
    FILE *f = fopen(path.c_str(), "rb");
    if (!f) return "";
    mbedtls_sha256_context c;
    mbedtls_sha256_init(&c);
    mbedtls_sha256_starts_ret(&c, 0);
    static unsigned char buf[16 * 1024];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) mbedtls_sha256_update_ret(&c, buf, n);
    fclose(f);
    unsigned char out[32];
    mbedtls_sha256_finish_ret(&c, out);
    mbedtls_sha256_free(&c);
    char hex[65];
    for (int i = 0; i < 32; i++) snprintf(hex + i * 2, 3, "%02x", out[i]);
    return std::string(hex, 64);
}

inline std::string jsonEscape(const std::string &s) {
    std::string o;
    o.reserve(s.size() + 16);
    for (unsigned char c : s) {
        switch (c) {
            case '"': o += "\\\""; break;
            case '\\': o += "\\\\"; break;
            case '\n': o += "\\n"; break;
            case '\r': break;
            case '\t': o += "\\t"; break;
            default:
                if (c < 0x20) { char b[8]; snprintf(b, sizeof(b), "\\u%04x", c); o += b; }
                else o += (char)c;
        }
    }
    return o;
}

inline const char *caFile() {
    static std::string path = std::string(kDir) + "/cacert.pem";
    struct stat st;
    if (stat(path.c_str(), &st) != 0 || (size_t)st.st_size != sizeof(kCaBundle) - 1) {
        mkdir(kDir, 0777);
        if (FILE *f = fopen(path.c_str(), "wb")) {
            fwrite(kCaBundle, 1, sizeof(kCaBundle) - 1, f);
            fclose(f);
        }
    }
    return path.c_str();
}

// ------------------------------------------------------------ network (worker thread only)

struct Net {
    bool ok = false;
    Net() {
        static const SocketInitConfig cfg = {
            .tcp_tx_buf_size = 16 * 1024, .tcp_rx_buf_size = 32 * 1024,
            .tcp_tx_buf_max_size = 64 * 1024, .tcp_rx_buf_max_size = 128 * 1024,
            .udp_tx_buf_size = 512, .udp_rx_buf_size = 512,
            .sb_efficiency = 1, .bsd_service_type = BsdServiceType_Auto};
        ok = R_SUCCEEDED(socketInitialize(&cfg)) && curl_global_init(CURL_GLOBAL_DEFAULT) == CURLE_OK;
    }
    ~Net() {
        curl_global_cleanup();
        socketExit();
    }
};

inline size_t toString(char *p, size_t s, size_t n, void *u) { ((std::string *)u)->append(p, s * n); return s * n; }
inline size_t toFile(char *p, size_t s, size_t n, void *u) { return fwrite(p, s, n, (FILE *)u) * s; }

// GET into `body` (file == nullptr) or into `file`; POST when `post` is non-empty. Returns "" or an error.
inline std::string http(const std::string &url, std::string *body, FILE *file, const std::string &post = "") {
    CURL *c = curl_easy_init();
    if (!c) return "curl";
    struct curl_slist *h = nullptr;
    h = curl_slist_append(h, "Accept: application/vnd.github+json, application/json");
    if (!post.empty()) {
        h = curl_slist_append(h, "Content-Type: application/json");
        curl_easy_setopt(c, CURLOPT_POSTFIELDS, post.c_str());
        curl_easy_setopt(c, CURLOPT_POSTFIELDSIZE, (long)post.size());
    }
    curl_easy_setopt(c, CURLOPT_URL, url.c_str());
    curl_easy_setopt(c, CURLOPT_HTTPHEADER, h);
    curl_easy_setopt(c, CURLOPT_USERAGENT, "SaveSquirrel/" APP_VERSION " (Nintendo Switch; NX Zoo)");
    curl_easy_setopt(c, CURLOPT_FOLLOWLOCATION, 1L);
    curl_easy_setopt(c, CURLOPT_CONNECTTIMEOUT, 15L);
    curl_easy_setopt(c, CURLOPT_TIMEOUT, file ? 300L : 30L);
    curl_easy_setopt(c, CURLOPT_NOSIGNAL, 1L);
    curl_easy_setopt(c, CURLOPT_CAINFO, caFile());
    curl_easy_setopt(c, CURLOPT_SSL_VERIFYPEER, 1L);
    curl_easy_setopt(c, CURLOPT_SSL_VERIFYHOST, 2L);
    if (file) {
        curl_easy_setopt(c, CURLOPT_WRITEFUNCTION, toFile);
        curl_easy_setopt(c, CURLOPT_WRITEDATA, file);
    } else {
        curl_easy_setopt(c, CURLOPT_WRITEFUNCTION, toString);
        curl_easy_setopt(c, CURLOPT_WRITEDATA, body);
    }
    CURLcode rc = curl_easy_perform(c);
    long status = 0;
    curl_easy_getinfo(c, CURLINFO_RESPONSE_CODE, &status);
    curl_slist_free_all(h);
    curl_easy_cleanup(c);
    if (rc != CURLE_OK) return curl_easy_strerror(rc);
    if (status < 200 || status >= 300) return "HTTP " + std::to_string(status);
    return "";
}

inline void run(void (*job)()) {
    if (busy().exchange(true)) return;
    if (worker()) { worker()->join(); delete worker(); worker() = nullptr; }
    worker() = new std::thread([job] { job(); busy() = false; });
}

// ------------------------------------------------------------ update

inline void doCheck() {
    edit([](State &s) { s.st = St::Checking; s.text = "检查中…"; });
    Net net;
    std::string body, err = net.ok ? http(std::string("https://api.github.com/repos/") + NXZOO_GITHUB_OWNER + "/" + kRepo + "/releases/latest", &body, nullptr)
                                   : "网络不可用";
    json::Value j;
    if (err.empty() && !json::parse(body, j)) err = "无法解析版本信息";
    if (!err.empty()) { edit([&](State &s) { s.st = St::Error; s.text = "失败：" + err; }); return; }
    State n;
    n.tag = j.str("tag_name");
    if (const json::Value *assets = j.get("assets")) {
        for (const auto &a : assets->a) {
            std::string name = a.str("name"), url = a.str("browser_download_url"), d = a.str("digest");
            std::string sha = d.rfind("sha256:", 0) == 0 ? d.substr(7) : "";
            if (name == "SaveSquirrel.ovl") { n.ovlUrl = url; n.ovlSha = sha; }
            if (name == "exefs.nsp") { n.nspUrl = url; n.nspSha = sha; }
        }
    }
    bool newer = cmpVersion(n.tag, APP_VERSION) > 0;
    edit([&](State &s) {
        s.tag = n.tag; s.ovlUrl = n.ovlUrl; s.ovlSha = n.ovlSha; s.nspUrl = n.nspUrl; s.nspSha = n.nspSha;
        if (!newer) { s.st = St::UpToDate; s.text = "已是最新 " APP_VERSION; }
        else if (s.ovlUrl.empty() || s.ovlSha.empty() || s.nspUrl.empty() || s.nspSha.empty()) { s.st = St::Error; s.text = n.tag + " 缺少安装文件"; }
        else { s.st = St::Available; s.text = "可更新到 " + n.tag + "（按 A 安装）"; }
    });
}

// Downloads `url` next to `dest`, checks its SHA-256, then moves it into place.
inline std::string fetchVerified(const std::string &url, const std::string &sha, const std::string &dest) {
    std::string part = dest + ".new";
    FILE *f = fopen(part.c_str(), "wb");
    if (!f) return "无法写入 " + part;
    std::string err = http(url, nullptr, f);
    fclose(f);
    if (err.empty() && sha256File(part) != sha) err = "校验失败";
    if (!err.empty()) { remove(part.c_str()); return err; }
    remove(dest.c_str());
    if (rename(part.c_str(), dest.c_str()) != 0) return "无法替换 " + dest;
    return "";
}

inline void doInstall() {
    State s0 = state();
    edit([](State &s) { s.st = St::Downloading; s.text = "下载中…"; });
    Net net;
    std::string err = net.ok ? "" : "网络不可用";
    if (err.empty()) err = fetchVerified(s0.nspUrl, s0.nspSha, kNsp);
    if (err.empty()) err = fetchVerified(s0.ovlUrl, s0.ovlSha, kOvl);
    edit([&](State &s) {
        if (err.empty()) { s.st = St::Installed; s.text = s0.tag + " 已安装，重启主机后生效"; }
        else { s.st = St::Error; s.text = "更新失败：" + err; }
    });
}

inline void checkOrInstall() {
    St st = state().st;
    if (st == St::Available) run(doInstall);
    else if (st != St::Installed) run(doCheck);
}

// ------------------------------------------------------------ crash reports

inline long lastSeenCrash() {
    long t = 0;
    if (FILE *f = fopen((std::string(kDir) + "/nxzoo_last_crash").c_str(), "r")) { if (fscanf(f, "%ld", &t) != 1) t = 0; fclose(f); }
    return t;
}
inline void setLastSeenCrash(long t) {
    if (FILE *f = fopen((std::string(kDir) + "/nxzoo_last_crash").c_str(), "w")) { fprintf(f, "%ld\n", t); fclose(f); }
}

// Looks for a sysmodule crash report newer than the last one handled. Call once when the overlay opens.
inline void scanCrashes() {
    const char *dir = "sdmc:/atmosphere/crash_reports";
    long seen = lastSeenCrash(), best = 0;
    std::string bestName;
    if (DIR *d = opendir(dir)) {
        while (struct dirent *e = readdir(d)) {
            std::string n = e->d_name;
            if (n.find(std::string("_") + kProgramId) == std::string::npos) continue;
            long t = atol(n.c_str());
            if (t > seen && t > best) { best = t; bestName = std::string(dir) + "/" + n; }
        }
        closedir(d);
    }
    edit([&](State &s) {
        s.crashFile = bestName;
        s.crashText = bestName.empty() ? "" : "系统模块崩溃过，按 A 上传报告";
    });
}

// The report minus raw memory (hex dump rows could hold the sync token).
inline std::string readCrash(const std::string &path) {
    FILE *f = fopen(path.c_str(), "r");
    if (!f) return "";
    std::string out;
    char line[512];
    bool dump = false;
    while (fgets(line, sizeof(line), f) && out.size() < 48 * 1024) {
        std::string l = line;
        if (l.find("Stack Dump") != std::string::npos || l.find("Memory Dump") != std::string::npos || l.find("TLS") == 0) dump = true;
        else if (!l.empty() && l[0] != ' ' && l[0] != '\t' && l.find(':') != std::string::npos && dump && l.find("Dump") == std::string::npos) dump = false;
        bool hexRow = l.size() > 20 && l.find(':') != std::string::npos && l.find("  ") != std::string::npos &&
                      strspn(l.c_str() + l.find_first_not_of(" \t"), "0123456789abcdefABCDEF") >= 8 && l.find('|') != std::string::npos;
        if (dump || hexRow) continue;
        out += l;
    }
    fclose(f);
    return out;
}

inline void doUpload() {
    State s0 = state();
    if (s0.crashFile.empty()) return;
    edit([](State &s) { s.st = St::Uploading; s.crashText = "上传中…"; });
    std::string text = readCrash(s0.crashFile);
    size_t pc = text.find("PC:");
    std::string where = pc == std::string::npos ? "" : text.substr(pc, text.find('\n', pc) - pc);
    unsigned char h[32];
    std::string key = std::string(APP_VERSION) + where;
    mbedtls_sha256_ret((const unsigned char *)key.data(), key.size(), h, 0);
    char fp[17];
    for (int i = 0; i < 8; i++) snprintf(fp + i * 2, 3, "%02x", h[i]);
    u32 v = hosversionGet();
    char fw[32];
    snprintf(fw, sizeof(fw), "%u.%u.%u", HOSVER_MAJOR(v), HOSVER_MINOR(v), HOSVER_MICRO(v));
    std::string body = std::string("{\"app\":\"SaveSquirrel\",\"version\":\"") + APP_VERSION + "\",\"build\":\"sysmodule " APP_VERSION
        "\",\"platform\":\"switch\",\"firmware\":\"" + fw + "\",\"summary\":\"系统模块崩溃 " + jsonEscape(where) +
        "\",\"fingerprint\":\"" + fp + "\",\"crash\":\"\",\"atmosphere\":\"" + jsonEscape(text) + "\",\"log\":\"\"}";
    Net net;
    std::string resp, err = net.ok ? http(NXZOO_CRASH_ENDPOINT, &resp, nullptr, body) : "网络不可用";
    long t = atol(s0.crashFile.c_str() + s0.crashFile.rfind('/') + 1);
    edit([&](State &s) {
        if (err.empty()) {
            json::Value j;
            int num = json::parse(resp, j) ? (int)j.num("number") : 0;
            s.st = St::Uploaded;
            s.crashText = num ? "已提交 #" + std::to_string(num) + "，感谢" : "已提交，感谢";
            s.crashFile.clear();
        } else {
            s.st = St::Error;
            s.crashText = "上传失败：" + err;
        }
    });
    if (err.empty()) setLastSeenCrash(t);
}

inline void dismissCrash() {
    State s0 = state();
    if (s0.crashFile.empty()) return;
    setLastSeenCrash(atol(s0.crashFile.c_str() + s0.crashFile.rfind('/') + 1));
    edit([](State &s) { s.crashFile.clear(); s.crashText.clear(); });
}

inline void upload() { run(doUpload); }

// Call from exitServices: waits for the worker (network calls time out on their own).
inline void finish() {
    if (worker()) { worker()->join(); delete worker(); worker() = nullptr; }
}

} // namespace nz
