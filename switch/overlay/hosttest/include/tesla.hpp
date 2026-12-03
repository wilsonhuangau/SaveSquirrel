// Host (macOS/Linux) mock of the libultrahand/libtesla API subset used by source/main.cpp.
//
// Purpose: run the REAL overlay page code under AddressSanitizer/UBSan with the SAME ownership and lifecycle
// rules as libultrahand, so use-after-free bugs of the "List::clear() frees the element the Gui still has
// focused" class show up on the desktop. It is NOT a renderer: Renderer only records the strings it is asked to
// draw. Everything here is a faithful *behavioural* copy of upstream; "UP:nnnn" refers to a line of
// lib/libultrahand/libtesla/include/tesla.hpp (v2.5.4 vendored copy) whose behaviour the code mirrors.
//
// Deliberately NOT modelled (see README / hosttest.cpp header): touch input, scrolling and the scissor/viewport
// (all items are laid out and drawn), key-repeat acceleration curve details, ZL/ZR skip, sounds/haptics,
// notifications, multi-threading (render thread / input thread), wallpaper/themes/translations.
#pragma once
#define SS_HOSTTEST 1  // lets main.cpp leave out the network code (nxzoo_ovl.hpp)
#include <algorithm>
#include <atomic>
#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <ctime>
#include <functional>
#include <list>
#include <memory>
#include <stack>
#include <string>
#include <utility>
#include <vector>

// ---- libnx scalar types / HID constants / services (only what main.cpp touches) -----------------
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef int32_t s32;
typedef int16_t s16;
typedef int64_t s64;
typedef u32 Result;
#define R_SUCCEEDED(r) ((r) == 0)

enum : u64 {
    HidNpadButton_A = 1ull << 0, HidNpadButton_B = 1ull << 1, HidNpadButton_X = 1ull << 2, HidNpadButton_Y = 1ull << 3,
    HidNpadButton_StickL = 1ull << 4, HidNpadButton_StickR = 1ull << 5, HidNpadButton_L = 1ull << 6, HidNpadButton_R = 1ull << 7,
    HidNpadButton_ZL = 1ull << 8, HidNpadButton_ZR = 1ull << 9, HidNpadButton_Plus = 1ull << 10, HidNpadButton_Minus = 1ull << 11,
    HidNpadButton_Left = 1ull << 12, HidNpadButton_Up = 1ull << 13, HidNpadButton_Right = 1ull << 14, HidNpadButton_Down = 1ull << 15,
    HidNpadButton_StickLLeft = 1ull << 16, HidNpadButton_StickLUp = 1ull << 17, HidNpadButton_StickLRight = 1ull << 18, HidNpadButton_StickLDown = 1ull << 19,
    HidNpadButton_StickRLeft = 1ull << 20, HidNpadButton_StickRUp = 1ull << 21, HidNpadButton_StickRRight = 1ull << 22, HidNpadButton_StickRDown = 1ull << 23,
    HidNpadButton_AnyLeft = HidNpadButton_Left | HidNpadButton_StickLLeft | HidNpadButton_StickRLeft,
    HidNpadButton_AnyUp = HidNpadButton_Up | HidNpadButton_StickLUp | HidNpadButton_StickRUp,
    HidNpadButton_AnyRight = HidNpadButton_Right | HidNpadButton_StickLRight | HidNpadButton_StickRRight,
    HidNpadButton_AnyDown = HidNpadButton_Down | HidNpadButton_StickLDown | HidNpadButton_StickRDown,
};
struct HidTouchState { u64 delta_time = 0; u32 attributes = 0, finger_id = 0, x = 0, y = 0, diameter_x = 0, diameter_y = 0, rotation_angle = 0; };
struct HidAnalogStickState { s32 x = 0, y = 0; };

#define HOSVER_MAJOR(v) (((v) >> 16) & 0xFF)
extern u32 g_mock_hosver; // set by the harness; default HOS 17.0.1
inline u32 hosversionGet() { return g_mock_hosver; }
inline Result fsdevMountSdmc() { return 0; }
inline int fsdevUnmountDevice(const char *) { return 0; }
inline Result timeInitialize() { return 0; }
inline void timeExit() {}
struct TimeCalendarTime { u16 year; u8 month, day, hour, minute, second, pad; };
struct TimeCalendarAdditionalInfo { u32 wday, yday; char tz[8]; s32 dst, offset; };
extern int g_mock_tz_hours; // local zone used by timeToCalendarTimeWithMyRule (harness sets it, default +8)
inline Result timeToCalendarTimeWithMyRule(u64 ts, TimeCalendarTime *out, TimeCalendarAdditionalInfo *) {
    time_t t = (time_t)ts + g_mock_tz_hours * 3600;
    struct tm tmv;
    gmtime_r(&t, &tmv);
    out->year = (u16)(tmv.tm_year + 1900); out->month = (u8)(tmv.tm_mon + 1); out->day = (u8)tmv.tm_mday;
    out->hour = (u8)tmv.tm_hour; out->minute = (u8)tmv.tm_min; out->second = (u8)tmv.tm_sec;
    return 0;
}

// Fake monotonic time (ns), advanced by the harness one frame at a time. Mirrors ult::nowNs().
extern long long g_mock_now_ns;

namespace ult { inline u64 nowNs() { return (u64)g_mock_now_ns; } }

namespace tsl {

constexpr u64 KEY_A = HidNpadButton_A, KEY_B = HidNpadButton_B, KEY_L = HidNpadButton_L, KEY_R = HidNpadButton_R;
constexpr u64 KEY_UP = HidNpadButton_AnyUp, KEY_DOWN = HidNpadButton_AnyDown, KEY_LEFT = HidNpadButton_AnyLeft, KEY_RIGHT = HidNpadButton_AnyRight;
constexpr u64 ALL_KEYS_MASK = 0xFFFFFFull;

enum class FocusDirection { None, Up, Down, Left, Right };
enum class InputMode { Controller, Touch, TouchScroll };

struct Color {
    union {
        struct { u16 r : 4, g : 4, b : 4, a : 4; };
        u16 rgba;
    };
    constexpr Color(u8 r_, u8 g_, u8 b_, u8 a_) : r(r_), g(g_), b(b_), a(a_) {}
    constexpr Color(u16 raw) : rgba(raw) {}
};

namespace style {
constexpr u32 ListItemDefaultHeight = 70;
namespace color {
inline const Color ColorFrame(0x7, 0x7, 0x7, 0x7), ColorTransparent(0x0, 0x0, 0x0, 0x0), ColorHighlight(0x0, 0xF, 0xD, 0xF),
    ColorText(0xF, 0xF, 0xF, 0xF), ColorDescription(0xA, 0xA, 0xA, 0xF), ColorClickAnimation(0x0, 0x2, 0x2, 0xF);
}
} // namespace style

// ---- renderer: records what is drawn -----------------------------------------------------------------
namespace gfx {
struct Drawn { std::string text; s32 x, y; float size; u16 rgba; };
class Renderer {
public:
    static Renderer &get() { static Renderer r; return r; }
    static Color a(const Color &c) { return c; } // UP: Renderer::a (opacity) -> identity here
    void startFrame() { frame.clear(); rects = 0; }
    std::vector<Drawn> frame; // every non-transparent string drawn during the current frame, in draw order
    int rects = 0;
    // UP: Renderer::drawString. Width model: CJK/non-ASCII = 1.0*size, ASCII = 0.5*size.
    static float width_of(const std::string &s, float size) {
        float w = 0;
        for (size_t i = 0; i < s.size();) {
            unsigned char c = (unsigned char)s[i];
            size_t n = c < 0x80 ? 1 : c < 0xE0 ? 2 : c < 0xF0 ? 3 : 4;
            w += (c < 0x80 ? 0.5f : 1.0f) * size;
            i += n;
        }
        return w;
    }
    std::pair<s32, s32> drawString(const std::string &s, bool, s32 x, s32 y, float size, Color c) {
        if (c.rgba != style::color::ColorTransparent.rgba) frame.push_back({s, x, y, size, c.rgba});
        return {(s32)width_of(s, size), (s32)size};
    }
    void drawRect(s32, s32, s32, s32, Color) { rects++; }
    // UP: getTextDimensions
    std::pair<s32, s32> getTextDimensions(const std::string &s, bool, float size) { return {(s32)width_of(s, size), (s32)size}; }
    // UP: limitStringLength -- truncates with "..." when wider than maxLength.
    std::string limitStringLength(const std::string &s, bool, float size, s32 maxLength) {
        if (width_of(s, size) <= (float)maxLength) return s;
        std::string o;
        for (size_t i = 0; i < s.size();) {
            unsigned char c = (unsigned char)s[i];
            size_t n = c < 0x80 ? 1 : c < 0xE0 ? 2 : c < 0xF0 ? 3 : 4;
            if (width_of(o + s.substr(i, n) + "...", size) > (float)maxLength) break;
            o += s.substr(i, n);
            i += n;
        }
        return o + "...";
    }
};
} // namespace gfx

class Gui;
class Overlay;

namespace elm {
inline std::atomic<bool> isTableScrolling{false};   // UP: tsl::elm::isTableScrolling
inline std::atomic<bool> s_directionalKeyReleased{true};
inline long g_stat_clearItems = 0, g_stat_itemsAdded = 0, g_stat_itemsFreed = 0; // harness statistics (not upstream)

// UP:5553 Element. Owns nothing; parents own children. Destructor drops the click listener first (UP:5558).
class Element {
public:
    Element() {}
    virtual ~Element() { m_clickListener = {}; }
    bool m_isTable = false, m_isItem = true; // UP:5563
    constexpr static inline auto a = &gfx::Renderer::a;

    virtual bool isTable() const { return m_isTable; }
    virtual bool isItem() const { return m_isItem; }
    virtual Element *requestFocus(Element *, FocusDirection) { return nullptr; } // UP:5612
    virtual bool onClick(u64 keys) { return m_clickListener(keys); }              // UP:5623
    virtual bool handleInput(u64, u64, const HidTouchState &, HidAnalogStickState, HidAnalogStickState) { return false; }
    virtual void draw(gfx::Renderer *) = 0;
    virtual void layout(u16, u16, u16, u16) = 0;
    virtual void setClickListener(std::function<bool(u64)> l) { m_clickListener = l; } // UP:6092
    virtual void setFocused(bool f) { m_focused = f; }                                   // UP:6162
    virtual void invalidate() {}
    // These WRITE to the element: a stale (freed) element pointer is flagged by ASan when they are called on it.
    void resetClickAnimation() { m_clickAnimationProgress = 0; }
    void shakeHighlight(FocusDirection) { m_shakeCount++; }
    bool isFocused() const { return m_focused; }

    void setBoundaries(s32 x_, s32 y_, s32 w, s32 h) { m_x = x_; m_y = y_; m_w = w; m_h = h; }
    s32 getX() const { return m_x; }
    s32 getY() const { return m_y; }
    s32 getWidth() const { return m_w; }
    s32 getHeight() const { return m_h; }
    s32 getLeftBound() const { return m_x; }
    s32 getTopBound() const { return m_y; }
    s32 getBottomBound() const { return m_y + m_h; }
    void setParent(Element *p) { m_parent = p; }  // UP:6143
    Element *getParent() { return m_parent; }      // UP:6150
    static InputMode getInputMode() { return s_inputMode; }
    static inline InputMode s_inputMode = InputMode::Controller;

    // harness introspection (not in upstream)
    virtual void collect(std::vector<Element *> &out) { out.push_back(this); }

protected:
    s32 m_x = 0, m_y = 0, m_w = 0, m_h = 0;
    Element *m_parent = nullptr;
    bool m_focused = false;
    int m_clickAnimationProgress = 0, m_shakeCount = 0;
    std::function<bool(u64)> m_clickListener = [](u64) { return false; }; // UP:6202
};

// UP:6208. Not focusable (m_isItem=false), counts as a "table" for list navigation.
class CustomDrawer : public Element {
public:
    CustomDrawer(std::function<void(gfx::Renderer *, s32, s32, s32, s32)> f) : m_f(std::move(f)) { m_isItem = false; m_isTable = true; }
    void draw(gfx::Renderer *r) override { m_f(r, m_x, m_y, m_w, m_h); }
    void layout(u16, u16, u16, u16) override {}
private:
    std::function<void(gfx::Renderer *, s32, s32, s32, s32)> m_f;
};

// UP:10306. Not focusable.
class CategoryHeader : public Element {
public:
    CategoryHeader(const std::string &title, bool = true) : m_text(title) { m_isItem = false; m_h = 33; }
    void draw(gfx::Renderer *r) override { r->drawString(m_text, false, m_x, m_y + 25, 16, style::color::ColorDescription); }
    void layout(u16, u16, u16, u16) override {}
    std::string m_text;
};

// UP:8900. Focusable (requestFocus returns this, UP:9146). Click: A -> m_clickListener via Element::onClick (UP:9021).
class ListItem : public Element {
public:
    bool m_touched = false;
    ListItem(const std::string &text, const std::string &value = "", bool = false) : m_text(text), m_value(value) { m_isItem = true; m_h = 70; }
    void draw(gfx::Renderer *r) override {
        r->drawString(m_text, false, m_x + 20, m_y + 45, 23, style::color::ColorText);
        if (!m_value.empty()) r->drawString(m_value, false, m_x + m_w - 120, m_y + 45, 20, style::color::ColorHighlight);
    }
    void layout(u16, u16, u16, u16) override { m_h = 70; }
    Element *requestFocus(Element *, FocusDirection) override { return this; } // UP:9146
    bool onClick(u64 keys) override { return Element::onClick(keys); }
    void setText(const std::string &t) { if (m_text != t) { m_text = t; m_maxWidth = 0; } } // UP:9150
    void setValue(const std::string &v, bool faint = false) {                              // UP:9160
        if (m_value != v || m_faint != faint) { m_value = v; m_faint = faint; m_maxWidth = 0; }
    }
    const std::string &getText() const { return m_text; }
    const std::string &getValue() const { return m_value; }
protected:
    std::string m_text, m_value, m_ellipsisText;
    s32 m_maxWidth = 0;
    bool m_faint = false;
};

// UP:7253 List. Owns its items (m_items). clear()/addItem()/removeItem() are DEFERRED and applied inside draw():
//   draw(): if (m_clearList) { clearItems(); return; }  -> frees every item, adds stay pending  (UP:7289)
//           then addPendingItems (UP:7297), removePendingItems (UP:7346), layout, draw items.
// Nothing here touches Gui::m_focusedElement: a Gui that still points at a freed item is left dangling (the bug class
// this harness exists for).
class List : public Element {
public:
    List() { isTableScrolling.store(false); }
    ~List() override { purgePendingItems(); clearItems(); } // UP:7279
    void draw(gfx::Renderer *r) override {
        if (m_clearList) { clearItems(); return; }                        // UP:7289
        if (!m_itemsToAdd.empty()) {                                      // UP:7297
            addPendingItems();
            if (!m_hasSetInitialFocusHack && !m_items.empty())            // UP:7331 first focusable item gets the focus index
                for (size_t i = 0; i < m_items.size(); ++i)
                    if (m_items[i]->m_isItem) { m_focusedIndex = (u16)i; m_hasSetInitialFocusHack = true; break; }
        }
        if (!m_itemsToRemove.empty()) removePendingItems();               // UP:7346
        layout(0, 0, 0, 0);
        for (Element *e : m_items) e->draw(r);
    }
    void layout(u16, u16, u16, u16) override { // UP:7507 (no scrolling: offset is always 0)
        s32 y = m_y;
        for (Element *e : m_items) { e->setBoundaries(m_x, y, m_w, e->getHeight()); y += e->getHeight(); }
        m_listHeight = y - m_y;
    }
    // UP:7558. Note the leading spacer when the list is "empty" and the first element is focusable, and that
    // actualItemCount is only reset by clearItems() (i.e. NOT by clear() itself).
    void addItem(Element *element, u16 height = 0, ssize_t index = -1) {
        if (!element) return;
        if (actualItemCount == 0 && element->m_isItem) {
            auto *spacer = new CustomDrawer([](gfx::Renderer *, s32, s32, s32, s32) {});
            spacer->setBoundaries(m_x, m_y, m_w, 29 + 4);
            spacer->setParent(this);
            m_itemsToAdd.emplace_back(-1, spacer);
        }
        if (height) element->setBoundaries(m_x, m_y, m_w, height);
        element->setParent(this);
        m_itemsToAdd.emplace_back(index, element);
        ++actualItemCount;
    }
    void removeItem(Element *e) { if (e) m_itemsToRemove.push_back(e); } // UP:7580
    void clear() { m_clearList = true; }                                  // UP:7588 -- ONLY sets a flag
    Element *requestFocus(Element *oldFocus, FocusDirection dir) override { // UP:7592
        if (m_clearList || !m_itemsToAdd.empty()) return nullptr;
        if (m_hasSetInitialFocusHack && dir == FocusDirection::None && m_focusedIndex < m_items.size()) {
            Element *nf = m_items[m_focusedIndex]->requestFocus(oldFocus, FocusDirection::None);
            if (nf && nf != oldFocus) return nf;
        }
        if (jumpToBottom) { jumpToBottom = false; return edge(oldFocus, true); }
        if (jumpToTop) { jumpToTop = false; return edge(oldFocus, false); }
        if (dir == FocusDirection::None) return initialFocus(oldFocus);
        if (dir == FocusDirection::Down) return down(oldFocus);
        if (dir == FocusDirection::Up) return up(oldFocus);
        return oldFocus;
    }
    bool jumpToTop = false, jumpToBottom = false; // UP: jumpToTop/jumpToBottom atomics (L / R release)

    // harness introspection
    const std::vector<Element *> &items() const { return m_items; }
    size_t pendingAdds() const { return m_itemsToAdd.size(); }
    bool clearPending() const { return m_clearList; }
    void collect(std::vector<Element *> &out) override {
        out.push_back(this);
        for (Element *e : m_items) e->collect(out);
        for (auto &p : m_itemsToAdd) p.second->collect(out);
    }

private:
    Element *initialFocus(Element *oldFocus) { // UP:8071 (the offset>0 branch is not modelled)
        for (size_t i = 0; i < m_items.size(); ++i)
            if (!m_items[i]->isTable()) {
                Element *nf = m_items[i]->requestFocus(oldFocus, FocusDirection::None);
                if (nf && nf != oldFocus) { m_focusedIndex = (u16)i; return nf; }
            }
        return nullptr;
    }
    void syncFocusIndex(Element *oldFocus, ssize_t &idx) { // UP:8470 pointer COMPARE only, never dereferences oldFocus
        for (size_t i = 0; i < m_items.size(); ++i)
            if (m_items[i] == oldFocus) { m_focusedIndex = (u16)i; idx = (ssize_t)i; break; }
    }
    Element *down(Element *oldFocus) { // UP:8187/8482, without scrolling; wraps to the top at the bottom wall (UP:8330)
        ssize_t idx = (ssize_t)m_focusedIndex + 1;
        if (oldFocus) { syncFocusIndex(oldFocus, idx); idx++; }
        for (; idx < (ssize_t)m_items.size(); ++idx) {
            Element *it = m_items[idx];
            m_focusedIndex = (u16)idx;
            if (it->isTable()) continue;
            Element *nf = it->requestFocus(oldFocus, FocusDirection::Down);
            if (nf && nf != oldFocus) return nf;
        }
        if (s_directionalKeyReleased.exchange(false)) return edge(oldFocus, false);
        return oldFocus;
    }
    Element *up(Element *oldFocus) { // UP:8264/8543
        ssize_t idx = (ssize_t)m_focusedIndex - 1;
        if (oldFocus) { syncFocusIndex(oldFocus, idx); idx--; }
        for (; idx >= 0; --idx) {
            if (idx >= (ssize_t)m_items.size()) continue;
            Element *it = m_items[idx];
            m_focusedIndex = (u16)idx;
            if (it->isTable()) continue;
            Element *nf = it->requestFocus(oldFocus, FocusDirection::Up);
            if (nf && nf != oldFocus) return nf;
        }
        if (s_directionalKeyReleased.exchange(false)) return edge(oldFocus, true);
        return oldFocus;
    }
    Element *edge(Element *oldFocus, bool bottom) { // UP:8709 handleJumpToEdge
        if (m_items.empty()) return oldFocus;
        for (ssize_t k = 0; k < (ssize_t)m_items.size(); ++k) {
            size_t i = bottom ? m_items.size() - 1 - (size_t)k : (size_t)k;
            if (m_items[i]->isTable()) continue;
            Element *nf = m_items[i]->requestFocus(oldFocus, FocusDirection::None);
            if (nf) { m_focusedIndex = (u16)i; return nf; }
        }
        return oldFocus;
    }
    void clearItems() { // UP:7733 -- deletes every live item
        g_stat_clearItems++;
        g_stat_itemsFreed += (long)m_items.size();
        for (Element *item : m_items) delete item;
        m_items = {};
        m_focusedIndex = 0;
        m_clearList = false;
        actualItemCount = 0;
        m_hasSetInitialFocusHack = false;
        isTableScrolling.store(false);
    }
    void addPendingItems() { // UP:7758
        for (auto [index, element] : m_itemsToAdd) {
            if (index >= 0 && (size_t)index < m_items.size()) m_items.insert(m_items.begin() + index, element);
            else m_items.push_back(element);
        }
        g_stat_itemsAdded += (long)m_itemsToAdd.size();
        m_itemsToAdd.clear();
    }
    void removePendingItems() { // UP:7778
        for (Element *element : m_itemsToRemove) {
            auto it = std::find(m_items.begin(), m_items.end(), element);
            if (it != m_items.end()) {
                size_t index = (size_t)(it - m_items.begin());
                m_items.erase(it);
                if (m_focusedIndex >= index && m_focusedIndex > 0) --m_focusedIndex;
                delete element;
            }
        }
        m_itemsToRemove = {};
    }
    void purgePendingItems() { for (auto &p : m_itemsToAdd) delete p.second; m_itemsToAdd = {}; } // UP:7795
    std::vector<Element *> m_items;
    std::vector<Element *> m_itemsToRemove;
    std::vector<std::pair<ssize_t, Element *>> m_itemsToAdd;
    u16 m_focusedIndex = 0;
    s32 m_listHeight = 0;
    bool m_clearList = false, m_hasSetInitialFocusHack = false;
    size_t actualItemCount = 0;
};

// UP:6386. Owns its content (setContent deletes the previous one immediately, UP:6726; ~OverlayFrame deletes it, UP:6431).
class OverlayFrame : public Element {
public:
    OverlayFrame(const std::string &title, const std::string &subtitle, bool = false) : m_title(title), m_subtitle(subtitle) {}
    ~OverlayFrame() override { delete m_content; }
    void draw(gfx::Renderer *r) override {
        setBoundaries(0, 0, 448, 720);
        r->drawString(m_title, false, 20, 50, 32, style::color::ColorText);
        r->drawString(m_subtitle, false, 20, 70, 15, style::color::ColorDescription);
        if (m_content) { layout(0, 0, 448, 720); m_content->draw(r); }
    }
    void layout(u16 px, u16 py, u16 pw, u16 ph) override { // UP:7000
        if (m_content) m_content->setBoundaries(px + 35, py + 97, pw - 85, ph - 73 - 105);
    }
    Element *requestFocus(Element *old, FocusDirection d) override { return m_content ? m_content->requestFocus(old, d) : nullptr; } // UP:7011
    void setContent(Element *c) { delete m_content; m_content = c; if (c) c->setParent(this); }
    void setTitle(const std::string &t) { m_title = t; }
    void setSubtitle(const std::string &s) { m_subtitle = s; }
    void collect(std::vector<Element *> &out) override { out.push_back(this); if (m_content) m_content->collect(out); }
    std::string m_title, m_subtitle;
private:
    Element *m_content = nullptr;
};
} // namespace elm

// ---- Gui: UP:13061 -----------------------------------------------------------------------------------
class Gui {
public:
    Gui() {}
    virtual ~Gui() { // UP:13072: deletes top element; does NOT reset m_focusedElement of itself (irrelevant, object is gone)
        delete m_topElement;
        delete m_bottomElement;
    }
    virtual elm::Element *createUI() = 0;
    virtual void update() {}
    virtual bool handleInput(u64, u64, const HidTouchState &, HidAnalogStickState, HidAnalogStickState) { return false; }
    elm::Element *getTopElement() { return m_topElement; }
    elm::Element *getFocusedElement() { return m_focusedElement; }
    // UP:13123 -- NOTE it dereferences oldFocus (setFocused(false)) and, via shakeHighlight, the new focus.
    inline void requestFocus(elm::Element *element, FocusDirection direction, bool shake = true) {
        elm::Element *oldFocus = m_focusedElement;
        if (element != nullptr) {
            m_focusedElement = element->requestFocus(oldFocus, direction);
            if (oldFocus != nullptr) oldFocus->setFocused(false);
            if (m_focusedElement != nullptr) m_focusedElement->setFocused(true);
        }
        if (shake && oldFocus == m_focusedElement && m_focusedElement != nullptr) m_focusedElement->shakeHighlight(direction);
    }
    // UP:13150
    inline void removeFocus(elm::Element *element = nullptr) {
        if (element == nullptr || element == m_focusedElement) {
            if (m_focusedElement != nullptr) { m_focusedElement->setFocused(false); m_focusedElement = nullptr; }
        }
    }
    inline void restoreFocus() { m_initialFocusSet = false; } // UP:13162
protected:
    constexpr static inline auto a = &gfx::Renderer::a;
private:
    elm::Element *m_focusedElement = nullptr, *m_topElement = nullptr, *m_bottomElement = nullptr;
    bool m_initialFocusSet = false;
    friend class Overlay;
    void draw(gfx::Renderer *r) { if (m_topElement) m_topElement->draw(r); }
    bool initialFocusSet() { return m_initialFocusSet; }
    void markInitialFocusSet() { m_initialFocusSet = true; }
};

template <typename G, typename... Args> std::unique_ptr<tsl::Gui> &changeTo(Args &&...args);
template <typename G, typename... Args> std::unique_ptr<tsl::Gui> &swapTo(Args &&...args);
void goBack(u32 count = 1);

// ---- Overlay: UP:13225 -------------------------------------------------------------------------------
class Overlay {
protected:
    Overlay() {}
public:
    virtual ~Overlay() {}
    virtual void initServices() {}
    virtual void exitServices() {}
    virtual std::unique_ptr<tsl::Gui> loadInitialGui() = 0;
    template <typename T, typename... Args> constexpr inline std::unique_ptr<T> initially(Args &&...args) { return std::make_unique<T>(args...); } // UP:13433

    static Overlay *get() { return s_instance; }
    std::unique_ptr<tsl::Gui> &getCurrentGui() { return m_guiStack.top(); } // UP:13255
    bool stackEmpty() const { return m_guiStack.empty(); }
    size_t stackSize() const { return m_guiStack.size(); }
    bool shouldClose() const { return m_shouldClose; }
    Gui *top() { return m_guiStack.empty() ? nullptr : m_guiStack.top().get(); }
    std::vector<Gui *> guis() { // bottom -> top (harness introspection; std::stack has no iterators)
        struct Peek : std::stack<std::unique_ptr<tsl::Gui>, std::list<std::unique_ptr<tsl::Gui>>> { static auto &c_of(std::stack<std::unique_ptr<tsl::Gui>, std::list<std::unique_ptr<tsl::Gui>>> &s) { return s.*(&Peek::c); } };
        std::vector<Gui *> v;
        for (auto &g : Peek::c_of(m_guiStack)) v.push_back(g.get());
        return v;
    }

    // what tsl::loop() does at startup (UP:16128..): services, initial Gui, createUI
    void begin() {
        s_instance = this;
        isNavigatingBackwards = false; // fresh process
        initServices();
        auto gui = loadInitialGui();
        gui->m_topElement = gui->createUI();
        m_guiStack.push(std::move(gui));
    }
    void end() { while (!m_guiStack.empty()) m_guiStack.pop(); exitServices(); if (s_instance == this) s_instance = nullptr; }

    // UP:13566 Overlay::loop(): update() then draw() of the TOP Gui.
    void loop() {
        auto &r = gfx::Renderer::get();
        r.startFrame();
        if (m_guiStack.empty()) return;
        getCurrentGui()->update();
        getCurrentGui()->draw(&r);
    }

    // UP:14277 swapTo / UP:14232 changeTo / UP:14336 goBack: all IMMEDIATE (no deferral upstream!). goBack pops
    // (= destroys) the current Gui synchronously, even when called from one of its own click listeners.
    std::unique_ptr<tsl::Gui> &changeTo(std::unique_ptr<tsl::Gui> &&gui) {
        if (m_guiStack.top() != nullptr && m_guiStack.top()->m_focusedElement != nullptr)
            m_guiStack.top()->m_focusedElement->resetClickAnimation(); // UP:14234: derefs the (possibly stale) focus
        isNavigatingBackwards = false;
        gui->m_topElement = gui->createUI();
        m_guiStack.push(std::move(gui));
        return m_guiStack.top();
    }
    std::unique_ptr<tsl::Gui> &swapTo(std::unique_ptr<tsl::Gui> &&gui, u32 count = 1) {
        isNavigatingBackwards = true;
        u32 n = std::min<u32>(count, (u32)m_guiStack.size());
        if (n < 1) n = 1;
        for (u32 i = 0; i < n && !m_guiStack.empty(); ++i) m_guiStack.pop();
        if (!m_guiStack.empty() && m_guiStack.top()->m_focusedElement) m_guiStack.top()->m_focusedElement->resetClickAnimation();
        isNavigatingBackwards = false;
        gui->m_topElement = gui->createUI();
        m_guiStack.push(std::move(gui));
        return m_guiStack.top();
    }
    void goBack(u32 count = 1) {
        isNavigatingBackwards = true;
        u32 n = std::min<u32>(count, (u32)m_guiStack.size());
        for (u32 i = 0; i < n && !m_guiStack.empty(); ++i) m_guiStack.pop();
        if (m_guiStack.empty()) m_shouldClose = true; // UP:14377 close(); CloseOnExit is the default launch flag
    }

    // UP:13686 Overlay::handleInput, button/focus part (touch handling removed). Line refs are to the upstream blocks.
    void handleInput(u64 keysDown, u64 keysHeld) {
        if (m_guiStack.empty()) return;
        auto &currentGui = getCurrentGui();
        elm::Element *currentFocus = currentGui->getFocusedElement(); // UP:13717 captured ONCE, before any handler runs
        const HidTouchState touch{};
        const HidAnalogStickState stick{};

        // B: Gui::handleInput(KEY_B) first, else goBack()                                   UP:13787
        if ((keysDown & KEY_B) && !(keysHeld & ~KEY_B & ALL_KEYS_MASK)) {
            if (!currentGui->handleInput(KEY_B, 0, touch, stick, stick)) this->goBack();
            return;
        }
        if (currentGui.get() != m_lastGuiPtr) m_lastGuiPtr = currentGui.get();
        auto *topElement = currentGui->getTopElement();

        // initial focus                                                                      UP:13820
        if (!currentFocus) {
            if (!topElement) return;
            if (!currentGui->initialFocusSet() && !(keysDown & (KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT))) {
                currentGui->requestFocus(topElement, FocusDirection::None);
                currentGui->markInitialFocusSet();
            }
        }
        // after goBack(): first direction key re-focuses                                     UP:13828
        if (isNavigatingBackwards && !currentFocus && topElement && (keysDown & (KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT))) {
            currentGui->requestFocus(topElement, FocusDirection::None);
            currentGui->markInitialFocusSet();
            isNavigatingBackwards = false;
            m_pressTime = m_lastEvent = (long long)ult::nowNs();
            m_singleHandled = false;
        }
        // no focus & no touch: keep trying to focus the first item (this is what heals a freshly rebuilt list) UP:13838
        if (!currentFocus && !isNavigatingBackwards && topElement) {
            currentGui->removeFocus();
            currentGui->requestFocus(topElement, FocusDirection::None);
        }

        Gui *const guiPtrBefore = currentGui.get(); // UP:13873
        bool handled = false;
        // UP:13877: for (p = currentFocus; !handled && p; p = p->getParent()) handled = p->onClick(keysDown) || p->handleInput(..)
        // Upstream evaluates p->getParent() AFTER the body, i.e. on an element that a goBack() inside onClick has
        // already freed (a benign read of freed memory upstream). The overlay defers navigation out of handlers, so this must stay clean. Upstream order is the DEFAULT; define MOCK_LENIENT_PARENT_READ to read the parent first.
        for (elm::Element *p = currentFocus; !handled && p;) {
#ifndef MOCK_LENIENT_PARENT_READ
            handled = p->onClick(keysDown) || p->handleInput(keysDown, keysHeld, touch, stick, stick);
            p = p->getParent();
#else
            elm::Element *parent = p->getParent();
            handled = p->onClick(keysDown) || p->handleInput(keysDown, keysHeld, touch, stick, stick);
            p = parent;
#endif
        }
        if (m_guiStack.empty() || getCurrentGui().get() != guiPtrBefore) return; // UP:13884
        handled |= currentGui->handleInput(keysDown, keysHeld, touch, stick, stick);
        if (m_guiStack.empty() || getCurrentGui().get() != guiPtrBefore) return; // UP:13889

        // directional-key release tracking                                                   UP:13893
        {
            const bool dirHeld = (keysHeld & (KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT)) != 0;
            if (!dirHeld && m_lastDirPressed) elm::s_directionalKeyReleased.store(true);
            else if (dirHeld && m_lastDirPressed) elm::s_directionalKeyReleased.store(false);
            m_lastDirPressed = dirHeld;
        }
        // L / R release = jump to first / last item (isolated, < 400 ms)                      UP:14002
        {
            elm::List *lst = nullptr;
            if (topElement) {
                std::vector<elm::Element *> all;
                topElement->collect(all);
                for (auto *e : all) if (auto *l = dynamic_cast<elm::List *>(e)) { lst = l; break; }
            }
            auto jump = [&](bool pressed, bool others, bool &was, bool &iso, long long &t0, bool top) {
                if (pressed) {
                    if (!was) { t0 = (long long)ult::nowNs(); iso = !others; }
                    if (others) iso = false;
                    was = true;
                } else {
                    if (was && iso && !others && (long long)ult::nowNs() - t0 < 400000000ll) {
                        if (lst) (top ? lst->jumpToTop : lst->jumpToBottom) = true;
                        currentGui->requestFocus(topElement, FocusDirection::None);
                    }
                    was = iso = false;
                }
            };
            jump((keysHeld & KEY_L) != 0, (keysHeld & ~KEY_L & ALL_KEYS_MASK) != 0, m_lWas, m_lIso, m_lT0, true);
            jump((keysHeld & KEY_R) != 0, (keysHeld & ~KEY_R & ALL_KEYS_MASK) != 0, m_rWas, m_rIso, m_rT0, false);
        }

        // single arrow key: focus move + repeat                                              UP:13915
        const int nDirs = ((keysHeld & KEY_UP) != 0) + ((keysHeld & KEY_DOWN) != 0) + ((keysHeld & KEY_LEFT) != 0) + ((keysHeld & KEY_RIGHT) != 0);
        const bool singleArrow = nDirs == 1 && !(keysHeld & ~(KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT) & ALL_KEYS_MASK);
        const long long now = (long long)ult::nowNs();
        if (!handled && currentFocus && singleArrow) {
            // UP:13950: uses the STALE currentFocus captured before the handlers ran
            if (keysDown) {
                m_pressTime = m_lastEvent = now;
                m_singleHandled = false;
                if (keysHeld & KEY_UP) currentGui->requestFocus(topElement, FocusDirection::Up, true);
                else if (keysHeld & KEY_DOWN) currentGui->requestFocus(currentFocus ? currentFocus->getParent() : topElement, FocusDirection::Down, true);
                else if (keysHeld & KEY_LEFT) currentGui->requestFocus(currentFocus ? currentFocus->getParent() : topElement, FocusDirection::Left, true);
                else if (keysHeld & KEY_RIGHT) currentGui->requestFocus(currentFocus ? currentFocus->getParent() : topElement, FocusDirection::Right, true);
            }
            if (!m_singleHandled && now - m_pressTime >= 340000000ll) m_singleHandled = true; // CLICK_THRESHOLD_NS
            if (m_singleHandled && now - m_lastEvent >= 67000000ll) {                           // key repeat
                m_lastEvent = now;
                if (keysHeld & KEY_UP) currentGui->requestFocus(topElement, FocusDirection::Up, false);
                else if (keysHeld & KEY_DOWN) currentGui->requestFocus(currentFocus->getParent(), FocusDirection::Down, false);
                else if (keysHeld & KEY_LEFT) currentGui->requestFocus(currentFocus->getParent(), FocusDirection::Left, false);
                else if (keysHeld & KEY_RIGHT) currentGui->requestFocus(currentFocus->getParent(), FocusDirection::Right, false);
            }
        } else if (!singleArrow) {
            m_pressTime = m_lastEvent = now;
        }
    }

    static inline bool isNavigatingBackwards = false;

private:
    using GuiPtr = std::unique_ptr<tsl::Gui>;
    std::stack<GuiPtr, std::list<GuiPtr>> m_guiStack; // UP:13439 (list-backed: references stay valid until popped)
    static inline Overlay *s_instance = nullptr;
    bool m_shouldClose = false, m_lastDirPressed = true, m_singleHandled = false;
    bool m_lWas = false, m_lIso = false, m_rWas = false, m_rIso = false;
    long long m_pressTime = 0, m_lastEvent = 0, m_lT0 = 0, m_rT0 = 0;
    Gui *m_lastGuiPtr = nullptr;
};

template <typename G, typename... Args> std::unique_ptr<tsl::Gui> &changeTo(Args &&...args) { // UP:15750
    return Overlay::get()->changeTo(std::make_unique<G>(std::forward<Args>(args)...));
}
template <typename G, typename... Args> std::unique_ptr<tsl::Gui> &swapTo(Args &&...args) {
    return Overlay::get()->swapTo(std::make_unique<G>(std::forward<Args>(args)...), 1);
}
inline void goBack(u32 count) { Overlay::get()->goBack(count); } // UP:15780

// main() of the overlay is `return tsl::loop<SaveSyncOverlay>(argc, argv);` -- the harness has its own driver.
template <typename TOverlay> int loop(int, char **) { return 0; }

} // namespace tsl
