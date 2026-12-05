// SaveSquirrel Ultrahand/Tesla overlay. Reads sdmc:/config/SaveSquirrel/{status,history}.json and writes
// command files sdmc:/config/SaveSquirrel/cmd/<unix-ms>.cmd for the sysmodule. Does not link the Rust core.
#define TESLA_INIT_IMPL
#include <tesla.hpp>
#include <exception_wrap.hpp> // required by USE_EXCEPTION_WRAP (see Makefile)

#include <sys/stat.h>
#include <unistd.h>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <ctime>

#ifndef SS_HOSTTEST
#include "nxzoo_ovl.hpp"
#else
// Host tests do not model the network: the update / crash report rows are inert there.
#ifndef APP_VERSION
#define APP_VERSION "0.0.0-hosttest"
#endif
namespace nz {
enum class St { Idle };
struct State { St st = St::Idle; std::string text, crashFile, crashText; uint32_t gen = 0; };
inline State state() { return {}; }
inline void checkOrInstall() {}
inline void upload() {}
inline void dismissCrash() {}
inline void scanCrashes() {}
inline void finish() {}
}  // namespace nz
#endif
#include "model.hpp"

using Clock = std::chrono::steady_clock;

namespace {

constexpr const char *kStatusPath = SS_DIR "/status.json";
constexpr const char *kHistoryPath = SS_DIR "/history.json";
constexpr const char *kCmdDir = SS_DIR "/cmd";
constexpr const char *kNote = "需挂载的操作会在游戏关闭后执行";

int64_t g_tz = 0;                 // local time offset in seconds
Clock::time_point g_toastUntil{}; // "命令已发送" notice

// ---- file helpers -----------------------------------------------------------------------------
bool stat_file(const char *path, ss::FileStamp &fs) {
    struct stat st;
    if (stat(path, &st) != 0) { fs = ss::FileStamp(); return false; }
    fs.mtime = (int64_t)st.st_mtime;
    fs.size = (int64_t)st.st_size;
    return true;
}

bool read_file(const char *path, std::string &out) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    out.clear();
    char buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) {
        out.append(buf, n);
        if (out.size() > (8u << 20)) break; // sanity cap
    }
    fclose(f);
    return true;
}

// Write cmd/<unix-ms>.cmd (tmp name first, then rename, so the sysmodule never sees a partial file).
bool send_command(const std::string &line) {
    mkdir(SS_DIR, 0777);
    mkdir(kCmdDir, 0777);
    int64_t ms = (int64_t)std::chrono::duration_cast<std::chrono::milliseconds>(
                     std::chrono::system_clock::now().time_since_epoch()).count();
    std::string fin, tmp;
    for (int i = 0; i < 1000; i++, ms++) {
        fin = std::string(kCmdDir) + "/" + ss::cmd_file_name(ms);
        if (access(fin.c_str(), F_OK) != 0) break;
    }
    tmp = fin.substr(0, fin.size() - 4) + ".tmp";
    FILE *f = fopen(tmp.c_str(), "wb");
    if (!f) return false;
    std::string body = ss::cmd_file_content(line);
    bool ok = fwrite(body.data(), 1, body.size(), f) == body.size();
    ok = (fclose(f) == 0) && ok;
    if (!ok || rename(tmp.c_str(), fin.c_str()) != 0) { remove(tmp.c_str()); return false; }
    return true;
}

void toast(bool ok) {
    // errors are shown through the same channel with a different text
    g_toastUntil = Clock::now() + std::chrono::milliseconds(ok ? 2000 : 3000);
}
bool g_lastSendOk = true;
void send(const std::string &line) {
    g_lastSendOk = send_command(line);
    toast(g_lastSendOk);
}

// pair/test commands in flight: show "..." until status carries a new result (or 15 s pass)
struct Pending {
    bool on = false;
    ss::OpState snap;
    Clock::time_point until{};
    void start(const ss::OpState &cur) { on = true; snap = cur; until = Clock::now() + std::chrono::seconds(15); }
    void check(const ss::OpState &cur) { if (on && (cur != snap || Clock::now() > until)) on = false; }
};
Pending g_pairPending, g_testPending;

// ---- status store -----------------------------------------------------------------------------
struct Store {
    ss::StatusDoc doc;
    ss::FileStamp stamp;
    uint32_t gen = 0; // bumped whenever a new status.json was parsed
    Clock::time_point next{};

    void poll(bool force = false) {
        auto now = Clock::now();
        if (!force && now < next) return;
        next = now + std::chrono::milliseconds(1000);
        ss::FileStamp fs;
        if (!stat_file(kStatusPath, fs)) {
            if (doc.valid) { doc = ss::StatusDoc(); gen++; }
            stamp = ss::FileStamp();
            return;
        }
        // "updated" (unix ms) decides; without it fall back to the FAT mtime/size
        g_pairPending.check(doc.pair);
        g_testPending.check(doc.test);
        if (doc.valid && doc.updated < 0 && fs == stamp) return;
        std::string text;
        ss::StatusDoc nd;
        if (read_file(kStatusPath, text) && ss::parse_status(text, nd)) {
            if (doc.valid && !ss::status_is_newer(doc, nd)) { stamp = fs; return; }
            doc = std::move(nd);
            stamp = fs;
            gen++;
            g_pairPending.check(doc.pair);
            g_testPending.check(doc.test);
        } // else: keep the previous document (file may be mid-write); retry next second
    }
    const ss::SaveEntry *find(const std::string &uid, const std::string &title) const {
        for (const auto &s : doc.saves)
            if (s.uid == uid && s.title == title) return &s;
        return nullptr;
    }
} g_store;

std::string header_text() {
    const auto &d = g_store.doc;
    if (!d.valid) return "未找到 status.json (系统模块未运行?)";
    std::string t = d.online ? "服务器在线" : "服务器离线";
    if (!d.device.empty()) t += " · " + d.device;
    if (d.paused) t += " · 已暂停";
    return t;
}

// ---- widgets ----------------------------------------------------------------------------------
class Frame : public tsl::elm::OverlayFrame {
public:
    using OverlayFrame::OverlayFrame;
    void draw(tsl::gfx::Renderer *r) override {
        OverlayFrame::draw(r);
        if (Clock::now() < g_toastUntil)
            r->drawString(g_lastSendOk ? "命令已发送" : "命令写入失败", false, 270, 693, 20,
                          g_lastSendOk ? tsl::style::color::ColorHighlight : tsl::Color(0xF, 0x4, 0x4, 0xF));
    }
};

// List item whose right-hand value has an arbitrary colour (ListItem only offers green/grey).
class ColorItem : public tsl::elm::ListItem {
public:
    ColorItem(const std::string &text, const std::string &value, tsl::Color c) : ListItem(text, value), m_color(c) {}
    void setColored(const std::string &text, const std::string &value, tsl::Color c) {
        if (text != m_text) setText(text);
        if (value != m_value || c.rgba != m_color.rgba) setValue(value);
        m_color = c;
    }
    void draw(tsl::gfx::Renderer *r) override {
        if (m_touched && Element::getInputMode() == tsl::InputMode::Touch)
            r->drawRect(getX(), getY(), getWidth(), getHeight(), a(tsl::style::color::ColorClickAnimation));
        if (m_maxWidth == 0) {
            auto vw = r->drawString(m_value.c_str(), false, 0, 0, 20, tsl::style::color::ColorTransparent).first;
            m_maxWidth = (s32)getWidth() > (s32)vw + 100 ? getWidth() - vw - 70 : 30;
            m_ellipsisText = r->limitStringLength(m_text, false, 22, m_maxWidth);
        }
        r->drawRect(getX(), getY(), getWidth(), 1, a(tsl::style::color::ColorFrame));
        r->drawRect(getX(), getTopBound(), getWidth(), 1, a(tsl::style::color::ColorFrame));
        r->drawString(m_ellipsisText.c_str(), false, getX() + 20, getY() + 45, 23, a(tsl::style::color::ColorText));
        r->drawString(m_value.c_str(), false, getX() + m_maxWidth + 45, getY() + 45, 20, a(m_color));
    }
private:
    tsl::Color m_color;
};

tsl::Color state_color(const ss::StateInfo &s) { return tsl::Color(s.r, s.g, s.b, 0xF); }

tsl::elm::ListItem *make_button(const std::string &text, const std::string &value, std::function<void()> fn) {
    auto *it = new tsl::elm::ListItem(text, value);
    it->setClickListener([fn](u64 keys) {
        if (keys & HidNpadButton_A) { fn(); return true; }
        return false;
    });
    return it;
}

std::string clip(tsl::gfx::Renderer *r, const std::string &s, float size, int w) { return r->limitStringLength(s, false, size, w); }

// Navigation requested from a click listener / handleInput is only queued and executed at the start of the next
// update(). libultrahand's focus walk keeps using the focused element (and its parents) after onClick() returns, so
// destroying the current Gui inside the handler (goBack/swapTo) would free memory it is still walking.
std::function<void()> g_nav;
void nav_back(int pops = 1) { g_nav = [pops]() { for (int i = 0; i < pops; i++) tsl::goBack(); }; }
template <typename G, typename... A> void nav_to(A... a) {
    g_nav = [... a = std::move(a)]() mutable { tsl::changeTo<G>(a...); };
}
// true if a navigation ran: the calling Gui may have been destroyed, return from update() immediately.
bool run_nav() {
    if (!g_nav) return false;
    auto f = std::move(g_nav);
    g_nav = nullptr;
    f();
    return true;
}

// Rebuild = swap in a brand-new List (the frame deletes the old one and its rows immediately). List::clear() is only a
// deferred flag, and it keeps rows queued by an earlier rebuild that no draw has applied yet, so two rebuilds before
// one draw (createUI + the first update()) showed every row twice. The caller must have dropped the Gui focus first.
tsl::elm::List *replace_list(tsl::elm::OverlayFrame *frame) {
    auto *list = new tsl::elm::List();
    frame->setContent(list);
    return list;
}

// ---- pages ------------------------------------------------------------------------------------
class HistoryPage;

class ConfirmPage : public tsl::Gui {
public:
    void update() override { run_nav(); }
    ConfirmPage(std::string uid, std::string title, ss::Revision rev) : m_uid(std::move(uid)), m_title(std::move(title)), m_rev(std::move(rev)) {}
    tsl::elm::Element *createUI() override {
        auto *frame = new Frame("确认恢复", "恢复到本机 (会先备份当前存档)");
        auto *list = new tsl::elm::List();
        list->addItem(new tsl::elm::CustomDrawer([this](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32 h) {
            const auto *s = g_store.find(m_uid, m_title);
            r->drawString(clip(r, s ? s->name() : m_title, 20, w - 30).c_str(), false, x + 15, y + 30, 20, tsl::style::color::ColorText);
            r->drawString(("版本 r" + std::to_string(m_rev.rev) + " · " + m_rev.device).c_str(), false, x + 15, y + 58, 18, tsl::style::color::ColorText);
            r->drawString((ss::fmt_time(m_rev.saved_at, g_tz) + " · " + ss::fmt_size(m_rev.size)).c_str(), false, x + 15, y + 82, 18, tsl::style::color::ColorDescription);
            r->drawString(kNote, false, x + 15, y + 108, 15, tsl::style::color::ColorDescription);
        }), 125);
        list->addItem(make_button("确认恢复", "r" + std::to_string(m_rev.rev), [this]() {
            send(ss::cmd_restore(m_uid, m_title, m_rev.rev));
            nav_back();
        }));
        list->addItem(make_button("取消", "", []() { nav_back(); }));
        frame->setContent(list);
        return frame;
    }
private:
    std::string m_uid, m_title;
    ss::Revision m_rev;
};

class HistoryPage : public tsl::Gui {
public:
    HistoryPage(std::string uid, std::string title) : m_uid(std::move(uid)), m_title(std::move(title)) {
        stat_file(kHistoryPath, m_before);
        m_sent = (int64_t)std::chrono::duration_cast<std::chrono::milliseconds>(
                        std::chrono::system_clock::now().time_since_epoch()).count();
        send(ss::cmd_save("history", m_uid, m_title));
        m_deadline = Clock::now() + std::chrono::seconds(20);
        m_next = Clock::now() + std::chrono::milliseconds(500);
    }
    tsl::elm::Element *createUI() override {
        m_frame = new Frame("历史版本", "");
        m_list = new tsl::elm::List();
        m_frame->setContent(m_list);
        rebuild();
        return m_frame;
    }
    void update() override {
        if (run_nav()) return; // this Gui may be gone now
        g_store.poll();
        auto now = Clock::now();
        if (m_state == Waiting && now >= m_next) {
            m_next = now + std::chrono::milliseconds(500);
            ss::FileStamp fs;
            std::string text;
            ss::HistoryDoc h;
            if (stat_file(kHistoryPath, fs) && read_file(kHistoryPath, text) && ss::parse_history(text, h) &&
                ss::history_fresh(h, m_uid, m_title, m_before, fs, m_sent)) {
                m_revs = std::move(h.revs);
                m_state = Ready;
                rebuild();
            } else if (now > m_deadline) {
                m_state = Timeout;
                rebuild();
            }
        }
    }
private:
    enum State { Waiting, Ready, Timeout };
    void rebuild() {
        const auto *s = g_store.find(m_uid, m_title);
        m_frame->setSubtitle(s ? s->name() : m_title);
        this->removeFocus(); /* focused item is about to be freed: drop focus (else next input calls a dangling element) */
        this->restoreFocus();
        m_list = replace_list(m_frame);
        if (m_state != Ready) {
            const char *msg = m_state == Waiting ? "正在向服务器请求历史版本..." : "超时: 未收到历史 (服务器离线?)";
            m_list->addItem(new tsl::elm::CustomDrawer([msg](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
                r->drawString(msg, false, x + 15, y + 35, 20, tsl::style::color::ColorText);
            }), 60);
            return;
        }
        if (m_revs.empty())
            m_list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
                r->drawString("云端没有历史版本", false, x + 15, y + 35, 20, tsl::style::color::ColorText);
            }), 60);
        for (const auto &rv : m_revs) {
            std::string text = "r" + std::to_string(rv.rev) + "  " + ss::fmt_time(rv.saved_at, g_tz) + "  " + rv.device;
            if (!rv.note.empty()) text += "  [" + rv.note + "]";
            auto *it = new tsl::elm::ListItem(text, ss::fmt_size(rv.size));
            ss::Revision copy = rv;
            it->setClickListener([this, copy](u64 keys) {
                if (keys & HidNpadButton_A) { nav_to<ConfirmPage>(m_uid, m_title, copy); return true; }
                return false;
            });
            m_list->addItem(it);
        }
    }
    std::string m_uid, m_title;
    Frame *m_frame = nullptr;
    tsl::elm::List *m_list = nullptr;
    ss::FileStamp m_before;
    int64_t m_sent = 0;
    State m_state = Waiting;
    std::vector<ss::Revision> m_revs;
    Clock::time_point m_deadline, m_next;
};

class GamePage : public tsl::Gui {
public:
    GamePage(std::string uid, std::string title) : m_uid(std::move(uid)), m_title(std::move(title)) {}
    tsl::elm::Element *createUI() override {
        m_frame = new Frame("存档详情", "");
        m_list = new tsl::elm::List();
        m_frame->setContent(m_list);
        syncFromStatus(true);
        rebuild();
        return m_frame;
    }
    void update() override {
        if (run_nav()) return; // this Gui may be gone now
        g_store.poll();
        if (m_gen != g_store.gen) {
            m_gen = g_store.gen;
            const auto *s = g_store.find(m_uid, m_title);
            bool conflict = s && s->status == "conflict";
            if (conflict != m_conflict) { syncFromStatus(false); rebuild(); }
            else syncFromStatus(false);
            refreshLabels();
        }
    }
private:
    void syncFromStatus(bool first) {
        const auto *s = g_store.find(m_uid, m_title);
        m_gen = g_store.gen;
        if (!s) return;
        m_conflict = s->status == "conflict";
        m_frame->setSubtitle(s->name() + (s->nickname.empty() ? "" : " · " + s->nickname));
        // adopt the server-side policy only when it changed there (keeps optimistic local toggles)
        if (first || s->policy_down != m_seenDown || s->policy_up != m_seenUp) {
            m_down = s->policy_down;
            m_up = s->policy_up;
        }
        m_seenDown = s->policy_down;
        m_seenUp = s->policy_up;
    }
    void refreshLabels() {
        if (m_downItem) m_downItem->setValue(ss::policy_label(m_down));
        if (m_upItem) m_upItem->setValue(ss::policy_label(m_up));
    }
    void rebuild() {
        this->removeFocus(); /* focused item is about to be freed: drop focus (else next input calls a dangling element) */
        this->restoreFocus();
        m_list = replace_list(m_frame);
        m_downItem = m_upItem = nullptr;
        m_list->addItem(new tsl::elm::CustomDrawer([this](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32) {
            const auto *s = g_store.find(m_uid, m_title);
            if (!s) { r->drawString("存档已不在状态列表中", false, x + 15, y + 30, 20, tsl::style::color::ColorText); return; }
            auto si = ss::state_info(s->status);
            int ly = y + 26;
            auto line = [&](const std::string &k, const std::string &v, tsl::Color c = tsl::style::color::ColorText) {
                r->drawString(k.c_str(), false, x + 15, ly, 17, tsl::style::color::ColorDescription);
                r->drawString(clip(r, v, 17, w - 120).c_str(), false, x + 105, ly, 17, c);
                ly += 24;
            };
            line("状态", si.label, state_color(si));
            line("本机版本", s->base_rev ? "r" + std::to_string(s->base_rev) : "-");
            line("云端版本", s->remote_rev ? "r" + std::to_string(s->remote_rev) : "-");
            line("云端设备", s->remote_device.empty() ? "-" : s->remote_device);
            line("云端时间", ss::fmt_time(s->remote_saved_at, g_tz));
            line("上次同步", ss::fmt_time(s->last_sync, g_tz));
            if (!s->error.empty()) line("错误", s->error, tsl::Color(0xF, 0x5, 0x5, 0xF));
        }), 190);
        m_downItem = make_button("启动时下载", ss::policy_label(m_down), [this]() { cycle(true); });
        m_upItem = make_button("退出时上传", ss::policy_label(m_up), [this]() { cycle(false); });
        m_list->addItem(m_downItem);
        m_list->addItem(m_upItem);
        m_list->addItem(make_button("上传本机存档", "", [this]() { send(ss::cmd_save("upload", m_uid, m_title)); }));
        m_list->addItem(make_button("下载云端存档", "", [this]() { send(ss::cmd_save("download", m_uid, m_title)); }));
        if (m_conflict) {
            m_list->addItem(new tsl::elm::CategoryHeader("冲突: 本机与云端都有改动"));
            m_list->addItem(make_button("保留本机", "", [this]() { send(ss::cmd_save("keep_local", m_uid, m_title)); }));
            m_list->addItem(make_button("使用云端", "", [this]() { send(ss::cmd_save("use_server", m_uid, m_title)); }));
        }
        m_list->addItem(make_button("历史版本", ">", [this]() { nav_to<HistoryPage>(m_uid, m_title); }));
        m_list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
            r->drawString(kNote, false, x + 15, y + 28, 15, tsl::style::color::ColorDescription);
        }), 40);
    }
    void cycle(bool down) {
        if (down) m_down = ss::policy_next(m_down); else m_up = ss::policy_next(m_up);
        refreshLabels();
        send(ss::cmd_policy(m_uid, m_title, m_down, m_up));
    }
    std::string m_uid, m_title;
    Frame *m_frame = nullptr;
    tsl::elm::List *m_list = nullptr;
    tsl::elm::ListItem *m_downItem = nullptr, *m_upItem = nullptr;
    std::string m_down = "ask", m_up = "ask", m_seenDown, m_seenUp;
    bool m_conflict = false;
    uint32_t m_gen = 0;
};

// ---- settings pages -----------------------------------------------------------------------------
const tsl::Color kRed(0xF, 0x4, 0x4, 0xF);
const tsl::Color kKey(0x3, 0x3, 0x4, 0xF);
const tsl::Color kBox(0x1, 0x1, 0x2, 0xF);

class EditorPage : public tsl::Gui {
public:
    void update() override { run_nav(); }
    using Text = std::function<std::string(const ss::NumEditor &, int)>;
    EditorPage(std::string title, std::string sub, ss::NumEditor ed, Text fieldText, std::string sep, std::function<std::string(const ss::NumEditor &)> preview,
               std::function<bool(const ss::NumEditor &)> save, int pops = 1)
        : m_title(std::move(title)), m_sub(std::move(sub)), m_ed(std::move(ed)), m_text(std::move(fieldText)), m_sep(std::move(sep)),
          m_preview(std::move(preview)), m_save(std::move(save)), m_pops(pops) {}
    tsl::elm::Element *createUI() override {
        auto *frame = new Frame(m_title, m_sub);
        frame->setContent(new tsl::elm::CustomDrawer([this](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32) {
            int cx = x + 20, cy = y + 90;
            for (size_t i = 0; i < m_ed.f.size(); i++) {
                std::string t = m_text(m_ed, (int)i);
                bool cur = (int)i == m_ed.cur;
                auto col = cur ? tsl::style::color::ColorHighlight : tsl::style::color::ColorText;
                int tw = r->drawString(t.c_str(), false, cx, cy, 30, col).first;
                if (cur) r->drawRect(cx, cy + 8, tw, 3, col);
                cx += tw;
                if (i + 1 < m_ed.f.size() && i < m_sep.size()) {
                    std::string sp(1, m_sep[i]);
                    cx += r->drawString(sp.c_str(), false, cx + 2, cy, 30, tsl::style::color::ColorDescription).first + 4;
                }
            }
            r->drawString(clip(r, m_preview(m_ed), 18, w - 30).c_str(), false, x + 20, y + 150, 18, tsl::style::color::ColorDescription);
            r->drawString(" 选择字段    修改数值 (可长按)", false, x + 20, y + 200, 17, tsl::style::color::ColorDescription);
            r->drawString("A 保存   B 取消", false, x + 20, y + 228, 17, tsl::style::color::ColorDescription);
        }));
        return frame;
    }
    bool handleInput(u64 down, u64 held, const HidTouchState &, HidAnalogStickState, HidAnalogStickState) override {
        if (down & HidNpadButton_AnyLeft) { m_ed.move(-1); return true; }
        if (down & HidNpadButton_AnyRight) { m_ed.move(1); return true; }
        int dir = 0;
        if (held & HidNpadButton_AnyUp) dir = 1;
        else if (held & HidNpadButton_AnyDown) dir = -1;
        if (dir == 0) { m_hold = 0; }
        else {
            m_hold++;
            if (m_hold == 1 || (m_hold > 20 && m_hold % 3 == 0)) m_ed.change(m_ed.f[m_ed.cur].digits >= 5 && m_hold > 60 ? dir * 10 : dir);
            return true;
        }
        if (down & HidNpadButton_A) {
            if (m_save(m_ed)) nav_back(m_pops);
            return true;
        }
        return false; // B and the rest: default (go back)
    }
private:
    std::string m_title, m_sub;
    ss::NumEditor m_ed;
    Text m_text;
    std::string m_sep;
    std::function<std::string(const ss::NumEditor &)> m_preview;
    std::function<bool(const ss::NumEditor &)> m_save;
    int m_pops = 1; // pages to close after a save (2 when opened from the server chooser)
    int m_hold = 0;
};

class ConfirmCmdPage : public tsl::Gui {
public:
    void update() override { run_nav(); }
    ConfirmCmdPage(std::string title, std::string msg, std::string okText, std::string cmd)
        : m_title(std::move(title)), m_msg(std::move(msg)), m_ok(std::move(okText)), m_cmd(std::move(cmd)) {}
    tsl::elm::Element *createUI() override {
        auto *frame = new Frame(m_title, "");
        auto *list = new tsl::elm::List();
        list->addItem(new tsl::elm::CustomDrawer([this](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32) {
            r->drawString(clip(r, m_msg, 19, w - 30).c_str(), false, x + 15, y + 35, 19, tsl::style::color::ColorText);
        }), 60);
        list->addItem(make_button(m_ok, "", [this]() { send(m_cmd); nav_back(); }));
        list->addItem(make_button("取消", "", []() { nav_back(); }));
        frame->setContent(list);
        return frame;
    }
private:
    std::string m_title, m_msg, m_ok, m_cmd;
};

// Server address as text: on-screen keyboard (host name or IP, optional :port).
class KeyboardPage : public tsl::Gui {
public:
    void update() override { run_nav(); }
    explicit KeyboardPage(const std::string &current) { m_kb.text = ss::server_text(current); }
    tsl::elm::Element *createUI() override {
        auto *frame = new Frame("服务器地址", "域名或 IP，可加 :端口");
        frame->setContent(new tsl::elm::CustomDrawer([this](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32) {
            const int left = x + 14, width = w - 28;
            // text box
            r->drawRect(left, y + 40, width, 50, kBox);
            r->drawRect(left, y + 88, width, 2, tsl::style::color::ColorHighlight);
            std::string shown = (ss::server_from_text(m_kb.text).rfind("https://", 0) == 0 ? "https://" : "http://") + m_kb.text;
            std::string vis = r->limitStringLength(shown, false, 22, width - 30);
            if (vis.size() < shown.size()) vis = "…" + shown.substr(shown.size() - std::min<size_t>(shown.size(), 26));
            int tw = r->drawString(vis.c_str(), false, left + 10, y + 74, 22, tsl::style::color::ColorText).first;
            if (m_blink < 30) r->drawRect(left + 12 + tw, y + 52, 2, 28, tsl::style::color::ColorHighlight);
            const bool ok = !ss::server_from_text(m_kb.text).empty();
            r->drawString(m_kb.text.empty() ? "例: saves.example.com:443 (https) 或 192.168.1.20:8080" : ok ? "地址格式正确" : "地址格式不正确",
                          false, left, y + 112, 15, ok || m_kb.text.empty() ? tsl::style::color::ColorDescription : kRed);
            // keys
            const int top = y + 130, kh = 46, gap = 4;
            for (int row = 0; row < m_kb.nrows(); row++) {
                int n = m_kb.width(row);
                int kw = (width - gap * (n - 1)) / n;
                for (int col = 0; col < n; col++) {
                    int kx = left + col * (kw + gap), ky = top + row * (kh + gap);
                    bool cur = row == m_kb.r && col == m_kb.c;
                    r->drawRect(kx, ky, kw, kh, cur ? tsl::style::color::ColorHighlight : kKey);
                    std::string label = row < (int)m_kb.rows.size() ? std::string(1, m_kb.rows[row][col]) : m_kb.actions[col];
                    auto col_t = cur ? tsl::Color(0x0, 0x0, 0x0, 0xF) : tsl::style::color::ColorText;
                    int lw = r->getTextDimensions(label, false, 22).first;
                    r->drawString(label.c_str(), false, kx + (kw - lw) / 2, ky + 31, 22, col_t);
                }
            }
            int hy = top + m_kb.nrows() * (kh + gap) + 28;
            r->drawString("A 输入   Y 删除   X 清空   + 保存   B 取消", false, left, hy, 16, tsl::style::color::ColorDescription);
            r->drawString(" 移动 (可长按)", false, left, hy + 26, 16, tsl::style::color::ColorDescription);
            if (!m_err.empty()) r->drawString(m_err.c_str(), false, left, hy + 54, 16, kRed);
        }));
        return frame;
    }
    bool handleInput(u64 down, u64 held, const HidTouchState &, HidAnalogStickState, HidAnalogStickState) override {
        m_blink = (m_blink + 1) % 60;
        int dr = 0, dc = 0;
        if (held & HidNpadButton_AnyUp) dr = -1;
        else if (held & HidNpadButton_AnyDown) dr = 1;
        else if (held & HidNpadButton_AnyLeft) dc = -1;
        else if (held & HidNpadButton_AnyRight) dc = 1;
        if (dr || dc) {
            m_hold++;
            if (m_hold == 1 || (m_hold > 18 && m_hold % 4 == 0)) m_kb.move(dr, dc);
            return true;
        }
        m_hold = 0;
        if (down & HidNpadButton_A) {
            m_err.clear();
            if (m_kb.press() == ss::Keyboard::Save) save();
            return true;
        }
        if (down & HidNpadButton_Y) { m_kb.backspace(); m_err.clear(); return true; }
        if (down & HidNpadButton_X) { m_kb.text.clear(); m_err.clear(); return true; }
        if (down & HidNpadButton_Plus) { save(); return true; }
        return false; // B: back
    }
private:
    void save() {
        std::string url = ss::server_from_text(m_kb.text);
        if (url.empty()) { m_err = "地址格式不正确"; return; }
        send(ss::cmd_config_server(url));
        nav_back(2); // keyboard + chooser -> settings
    }
    ss::Keyboard m_kb;
    std::string m_err;
    int m_hold = 0, m_blink = 0;
};

void open_ip_editor() {
    nav_to<EditorPage>(std::string("服务器地址"), std::string("IP 与端口"), ss::make_server_editor(g_store.doc.config.server),
        EditorPage::Text([](const ss::NumEditor &e, int i) { return std::to_string(e.f[i].v); }),
        std::string("...:"),
        std::function<std::string(const ss::NumEditor &)>([](const ss::NumEditor &e) { return ss::server_url(e); }),
        std::function<bool(const ss::NumEditor &)>([](const ss::NumEditor &e) {
            if (!ss::server_valid(e)) return false;
            send(ss::cmd_config_server(ss::server_url(e)));
            return true;
        }), 2);
}

class ServerChoicePage : public tsl::Gui {
public:
    void update() override { run_nav(); }
    tsl::elm::Element *createUI() override {
        auto *frame = new Frame("服务器地址", g_store.doc.config.server.empty() ? "未设置" : g_store.doc.config.server);
        auto *list = new tsl::elm::List();
        list->addItem(make_button("键盘输入", "域名或 IP", []() { nav_to<KeyboardPage>(g_store.doc.config.server); }));
        list->addItem(make_button("数字输入", "仅 IP", []() { open_ip_editor(); }));
        list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
            r->drawString("端口填 443 即使用 https；其余端口使用 http://", false, x + 15, y + 22, 14, tsl::style::color::ColorDescription);
        }), 34);
        frame->setContent(list);
        return frame;
    }
};

class SettingsPage : public tsl::Gui {
public:
    tsl::elm::Element *createUI() override {
        m_frame = new Frame("设置", "");
        auto *list = new tsl::elm::List();
        m_frame->setContent(list);
        g_store.poll(true);
        m_server = make_button("服务器", "", [this]() { editServer(); });
        m_pair = make_button("配对", "", [this]() { editPair(); });
        m_device = make_button("设备名称", "", [this]() { editDevice(); });
        m_enabled = make_button("启用同步", "", [this]() { send(ss::cmd_config_bool("enabled", !g_store.doc.config.enabled)); });
        m_relaunch = make_button("游戏更新后自动重开", "", [this]() {
            if (ss::relaunch_supported(HOSVER_MAJOR(hosversionGet()))) send(ss::cmd_config_bool("relaunch", !g_store.doc.config.relaunch));
        });
        m_idle = make_button("空闲检查间隔", "", [this]() { send(ss::cmd_config_idle(ss::idle_next(g_store.doc.config.idle_interval))); });
        m_test = make_button("测试连接", "", [this]() {
            g_testPending.start(g_store.doc.test);
            send("test");
            refresh();
        });
        auto *unpair = make_button("取消配对", "", []() {
            nav_to<ConfirmCmdPage>("取消配对", "清除本机令牌 (服务器与设备名保留)?", "确认取消配对", std::string("unpair"));
        });
        list->addItem(m_server);
        list->addItem(m_pair);
        list->addItem(m_device);
        list->addItem(new tsl::elm::CategoryHeader("选项"));
        list->addItem(m_enabled);
        list->addItem(m_relaunch);
        list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
            r->drawString(ss::relaunch_note(HOSVER_MAJOR(hosversionGet())), false, x + 15, y + 20, 15, tsl::style::color::ColorDescription);
        }), 30);
        list->addItem(m_idle);
        list->addItem(new tsl::elm::CategoryHeader("连接"));
        list->addItem(m_test);
        list->addItem(unpair);
        list->addItem(new tsl::elm::CategoryHeader("更新与反馈"));
        m_update = make_button("检查更新", "", []() { nz::checkOrInstall(); });
        m_crash = make_button("崩溃报告", "", []() { nz::upload(); });
        list->addItem(m_update);
        list->addItem(m_crash);
        list->addItem(make_button("忽略崩溃报告", "", []() { nz::dismissCrash(); }));
        list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
            r->drawString("报告公开在 GitHub Issues，只含版本和崩溃位置", false, x + 15, y + 20, 15, tsl::style::color::ColorDescription);
        }), 30);
        list->addItem(new tsl::elm::CategoryHeader("关于"));
        list->addItem(make_button("版本", APP_VERSION, []() {}));
        list->addItem(make_button("GitHub", "github.com/wilsonhuangau/SaveSquirrel", []() {}));
        list->addItem(make_button("许可证", "MIT · 插件 GPL-2.0", []() {}));
        refresh();
        return m_frame;
    }
    void update() override {
        if (run_nav()) return; // this Gui may be gone now
        g_store.poll();
        if (m_gen != g_store.gen || m_pp != g_pairPending.on || m_tp != g_testPending.on || m_nz != nz::state().gen) refresh();
    }
private:
    void refresh() {
        const auto &d = g_store.doc;
        m_gen = g_store.gen;
        m_pp = g_pairPending.on;
        m_tp = g_testPending.on;
        m_frame->setSubtitle(header_text());
        m_server->setValue(d.config.server.empty() ? "未设置" : d.config.server, d.config.server.empty());
        m_pair->setValue(ss::pair_text(d.pair, m_pp, d.config.token_set), !m_pp && d.pair.state != "error" && !d.config.token_set);
        m_device->setValue(d.config.device.empty() ? "-" : d.config.device);
        m_enabled->setValue(d.config.enabled ? "开" : "关", !d.config.enabled);
        {
            const u32 fw = HOSVER_MAJOR(hosversionGet());
            m_relaunch->setValue(ss::relaunch_value(fw, d.config.relaunch), !ss::relaunch_supported(fw) || !d.config.relaunch);
        }
        m_idle->setValue(ss::idle_label(d.config.idle_interval));
        m_test->setValue(ss::test_text(d.test, m_tp), d.test.state == "idle" && !m_tp);
        nz::State z = nz::state();
        m_nz = z.gen;
        m_update->setValue(z.text.empty() ? "当前 " APP_VERSION : z.text, z.text.empty());
        m_crash->setValue(z.crashText.empty() ? "无" : z.crashText, z.crashText.empty());
    }
    void editServer() { nav_to<ServerChoicePage>(); }
    void editPair() {
        std::string server = g_store.doc.config.server;
        if (server.empty()) { m_pair->setValue("请先设置服务器", true); return; }
        nav_to<EditorPage>(std::string("配对"), std::string("输入网页上显示的 6 位配对码"), ss::make_code_editor(),
            EditorPage::Text([](const ss::NumEditor &e, int i) { return std::to_string(e.f[i].v); }),
            std::string(""),
            std::function<std::string(const ss::NumEditor &)>([server](const ss::NumEditor &e) { return server + "  码 " + ss::code_string(e); }),
            std::function<bool(const ss::NumEditor &)>([server](const ss::NumEditor &e) {
                g_pairPending.start(g_store.doc.pair);
                send(ss::cmd_pair(server, ss::code_string(e)));
                return true;
            }));
    }
    void editDevice() {
        auto presets = std::make_shared<std::vector<std::string>>(ss::device_presets(g_store.doc.device_default));
        auto ed = ss::make_device_editor(*presets, g_store.doc.config.device);
        nav_to<EditorPage>(std::string("设备名称"), std::string("左右选择名称, 上下选择编号 (0 = 无)"), ed,
            EditorPage::Text([presets](const ss::NumEditor &e, int i) { return i == 0 ? (*presets)[e.f[0].v] : "#" + std::to_string(e.f[1].v); }),
            std::string(" "),
            std::function<std::string(const ss::NumEditor &)>([presets](const ss::NumEditor &e) { return ss::device_name(e, *presets); }),
            std::function<bool(const ss::NumEditor &)>([presets](const ss::NumEditor &e) {
                std::string n = ss::device_name(e, *presets);
                if (!ss::device_name_valid(n)) return false;
                send(ss::cmd_config_device(n));
                return true;
            }));
    }
    Frame *m_frame = nullptr;
    tsl::elm::ListItem *m_server, *m_pair, *m_device, *m_enabled, *m_relaunch, *m_idle, *m_test;
    tsl::elm::ListItem *m_update = nullptr, *m_crash = nullptr;
    uint32_t m_gen = 0, m_nz = 0;
    bool m_pp = false, m_tp = false;
};

class MainPage : public tsl::Gui {
public:
    tsl::elm::Element *createUI() override {
        m_frame = new Frame("SaveSquirrel", "");
        m_list = new tsl::elm::List();
        m_frame->setContent(m_list);
        g_store.poll(true);
        refresh(true);
        return m_frame;
    }
    void update() override {
        if (run_nav()) return; // this Gui may be gone now
        g_store.poll();
        if (m_gen != g_store.gen) refresh(false);
    }
private:
    void refresh(bool force) {
        m_gen = g_store.gen;
        const auto &d = g_store.doc;
        m_frame->setSubtitle(header_text());
        std::string sig = std::string(d.paused ? "P" : "R") + (d.configured ? "c" : "n") + (d.auth_error ? "a" : "-") + (d.valid ? "v" : "x");
        for (const auto &s : d.saves) sig += "|" + s.uid + s.title;
        if (force || sig != m_sig) {
            m_sig = sig;
            build();
        } else {
            for (size_t i = 0; i < m_items.size() && i < d.saves.size(); i++) apply(m_items[i], d.saves[i]);
        }
    }
    static void apply(ColorItem *it, const ss::SaveEntry &s) {
        auto si = ss::state_info(s.status);
        it->setColored(s.name() + (s.nickname.empty() ? "" : " · " + s.nickname), si.label, state_color(si));
    }
    void build() {
        const auto &d = g_store.doc;
        this->removeFocus(); /* focused item is about to be freed: drop focus (else next input calls a dangling element) */
        this->restoreFocus();
        m_list = replace_list(m_frame);
        m_items.clear();
        if (!d.configured || d.auth_error) {
            bool unconf = !d.configured;
            m_list->addItem(new tsl::elm::CustomDrawer([unconf](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32 h) {
                r->drawRect(x + 10, y + 6, w - 20, h - 12, tsl::Color(0x8, 0x1, 0x1, 0xF));
                r->drawString(unconf ? "未配置 → 设置" : "需要重新配对 → 设置", false, x + 22, y + 36, 21, tsl::Color(0xF, 0xF, 0xF, 0xF));
            }), 56);
        }
        if (!nz::state().crashFile.empty()) {
            m_list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32 w, s32 h) {
                r->drawRect(x + 10, y + 6, w - 20, h - 12, tsl::Color(0x8, 0x4, 0x1, 0xF));
                r->drawString("系统模块崩溃过 → 设置 → 崩溃报告", false, x + 22, y + 36, 19, tsl::Color(0xF, 0xF, 0xF, 0xF));
            }), 56);
        }
        m_list->addItem(make_button("设置", !d.configured ? "未配置" : d.auth_error ? "需要重新配对" : ">", []() { nav_to<SettingsPage>(); }));
        m_list->addItem(make_button("立即同步", "", []() { send(ss::cmd_simple("sync")); }));
        bool paused = d.paused;
        m_list->addItem(make_button(paused ? "恢复同步" : "暂停同步", paused ? "已暂停" : "运行中",
                                    [paused]() { send(ss::cmd_simple(paused ? "resume" : "pause")); }));
        m_list->addItem(new tsl::elm::CategoryHeader("存档 (" + std::to_string(d.saves.size()) + ")"));
        if (d.saves.empty()) {
            m_list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
                r->drawString(g_store.doc.valid ? "暂无存档 (等待系统模块扫描)" : "请确认 SaveSquirrel 系统模块已启动", false, x + 15, y + 35, 18, tsl::style::color::ColorDescription);
            }), 60);
        }
        for (const auto &s : d.saves) {
            auto *it = new ColorItem("", "", tsl::Color(0xF, 0xF, 0xF, 0xF));
            apply(it, s);
            std::string uid = s.uid, title = s.title;
            it->setClickListener([uid, title](u64 keys) {
                if (keys & HidNpadButton_A) { nav_to<GamePage>(uid, title); return true; }
                return false;
            });
            m_items.push_back(it);
            m_list->addItem(it);
        }
        m_list->addItem(new tsl::elm::CustomDrawer([](tsl::gfx::Renderer *r, s32 x, s32 y, s32, s32) {
            r->drawString(kNote, false, x + 15, y + 28, 15, tsl::style::color::ColorDescription);
        }), 40);
    }
    Frame *m_frame = nullptr;
    tsl::elm::List *m_list = nullptr;
    std::vector<ColorItem *> m_items;
    std::string m_sig = "?";
    uint32_t m_gen = 0;
};

} // namespace

class SaveSyncOverlay : public tsl::Overlay {
public:
    void initServices() override {
        fsdevMountSdmc();
        if (R_SUCCEEDED(timeInitialize())) {
            time_t now = time(nullptr);
            TimeCalendarTime ct;
            TimeCalendarAdditionalInfo info;
            if (R_SUCCEEDED(timeToCalendarTimeWithMyRule((u64)now, &ct, &info))) {
                int64_t local = ss::days_from_civil(ct.year, ct.month, ct.day) * 86400 + ct.hour * 3600 + ct.minute * 60 + ct.second;
                g_tz = local - (int64_t)now;
            }
            timeExit();
        }
        nz::scanCrashes();
    }
    void exitServices() override {
        nz::finish();
        fsdevUnmountDevice("sdmc");
    }
    std::unique_ptr<tsl::Gui> loadInitialGui() override { return initially<MainPage>(); }
};

int main(int argc, char **argv) {
    return tsl::loop<SaveSyncOverlay>(argc, argv);
}
