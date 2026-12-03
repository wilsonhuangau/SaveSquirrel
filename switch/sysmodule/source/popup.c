/* Popup: managed vi layer + linear RGBA4444 framebuffer, shared fonts via stb_truetype.
 * The vi/layer-stack/hidsys sequence follows what libtesla does (GPL-2.0; this is independent code). */
#include "popup.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <switch.h>

#include "host.h"

#define STB_TRUETYPE_IMPLEMENTATION
#define STBTT_STATIC
#include <stb_truetype.h> /* vendor/, found via -isystem so its warnings stay quiet */

#define FBW 640
#define FBH 360
#define LAYER_X 480 /* layer space is 1920x1080 */
#define LAYER_Y 270
#define LAYER_W 960
#define LAYER_H 540
#define MAX_LINES 24

u32 __nx_nv_transfermem_size = 0x40000;                    /* small gpu transfer memory (default is 8 MB) */
ViLayerFlags __nx_vi_stray_layer_flags = (ViLayerFlags)0;

typedef struct { u8 r, g, b; } RGB;

static u16 g_canvas[FBW * FBH];
static stbtt_fontinfo g_font[3]; /* Standard, ChineseSimplified, NintendoExt */
static int g_nfonts;
static int g_fonts_tried;

static void log_rc(const char *what, Result rc) {
    char l[128];
    snprintf(l, sizeof l, "popup: %s failed: %08x", what, rc);
    ssh_log(2, l);
}

/* ---------------- fonts / text ---------------- */

static int load_fonts(void) {
    if (g_fonts_tried) return g_nfonts > 0;
    g_fonts_tried = 1;
    static const PlSharedFontType types[3] = {PlSharedFontType_Standard, PlSharedFontType_ChineseSimplified, PlSharedFontType_NintendoExt};
    for (int i = 0; i < 3; i++) {
        PlFontData fd;
        Result rc = plGetSharedFontByType(&fd, types[i]);
        if (R_FAILED(rc)) { log_rc("plGetSharedFontByType", rc); if (i == 0) return 0; continue; }
        const unsigned char *d = fd.address;
        if (stbtt_InitFont(&g_font[g_nfonts], d, stbtt_GetFontOffsetForIndex(d, 0))) g_nfonts++;
    }
    return g_nfonts > 0;
}

static u32 u8next(const char **pp) {
    const unsigned char *p = (const unsigned char *)*pp;
    u32 c = *p++;
    int extra = 0;
    if (c < 0x80) extra = 0;
    else if ((c & 0xE0) == 0xC0) { c &= 0x1F; extra = 1; }
    else if ((c & 0xF0) == 0xE0) { c &= 0x0F; extra = 2; }
    else if ((c & 0xF8) == 0xF0) { c &= 0x07; extra = 3; }
    else { *pp = (const char *)p; return 0xFFFD; }
    while (extra-- && (*p & 0xC0) == 0x80) c = (c << 6) | (*p++ & 0x3F);
    *pp = (const char *)p;
    return c;
}

/* glyph fallback Standard -> ChineseSimplified -> NintendoExt */
static int find_glyph(u32 cp, const stbtt_fontinfo **fo, int *gi) {
    for (int i = 0; i < g_nfonts; i++) {
        int g = stbtt_FindGlyphIndex(&g_font[i], (int)cp);
        if (g) { *fo = &g_font[i]; *gi = g; return 1; }
    }
    return 0;
}

static float glyph_adv(u32 cp, float px) {
    const stbtt_fontinfo *f;
    int g;
    if (!find_glyph(cp, &f, &g)) return px * 0.5f;
    int adv, lsb;
    stbtt_GetGlyphHMetrics(f, g, &adv, &lsb);
    return (float)adv * stbtt_ScaleForPixelHeight(f, px);
}

static float measure(const char *s, const char *e, float px) {
    float w = 0;
    while (s < e) w += glyph_adv(u8next(&s), px);
    return w;
}

static int is_cjk(u32 c) { return c >= 0x2E80 && !(c >= 0xFF61 && c <= 0xFF9F); }
static int is_closing(u32 c) {
    switch (c) {
    case 0x3001: case 0x3002: case 0xFF0C: case 0xFF0E: case 0xFF01: case 0xFF1F: case 0xFF1A: case 0xFF1B:
    case 0x3009: case 0x300B: case 0x300D: case 0x300F: case 0xFF09: case 0x2026: case 0x201D: case 0x2019:
        return 1;
    default: return c == '.' || c == ',' || c == '!' || c == '?' || c == ')' || c == ':' || c == ';';
    }
}

typedef struct { const char *s; int len; float w; } Line;

static int emit(Line *L, int n, const char *s, const char *e, float w) {
    if (n >= MAX_LINES) return n;
    while (e > s && e[-1] == ' ') { e--; w -= glyph_adv(' ', 1); } /* width is only used for centering */
    L[n].s = s; L[n].len = (int)(e - s); L[n].w = w;
    return n + 1;
}

/* Word wrap: breaks after spaces and between CJK characters (not before closing punctuation). */
static int wrap(const char *text, float px, float maxw, Line *L) {
    int n = 0;
    const char *p = text, *ls = text, *brk = NULL;
    float x = 0;
    while (*p) {
        const char *cs = p;
        u32 cp = u8next(&p);
        if (cp == '\n') { n = emit(L, n, ls, cs, x); ls = p; x = 0; brk = NULL; continue; }
        float w = glyph_adv(cp, px);
        if (x + w > maxw && cp != ' ' && cs > ls) {
            const char *cut = brk ? brk : cs;
            n = emit(L, n, ls, cut, measure(ls, cut, px));
            ls = cut;
            x = measure(ls, cs, px);
            brk = NULL;
        }
        x += w;
        if (cp == ' ') brk = p;
        else if (is_cjk(cp)) {
            const char *q = p;
            if (!*q || !is_closing(u8next(&q))) brk = p;
        }
    }
    return emit(L, n, ls, p, x);
}

/* ---------------- drawing ---------------- */

static inline u16 pack(u8 r, u8 g, u8 b) { return (u16)((r >> 4) | ((g >> 4) << 4) | ((b >> 4) << 8) | (0xF << 12)); }

static void fill_rect(int x, int y, int w, int h, RGB c) {
    u16 v = pack(c.r, c.g, c.b);
    for (int j = y < 0 ? 0 : y; j < y + h && j < FBH; j++)
        for (int i = x < 0 ? 0 : x; i < x + w && i < FBW; i++) g_canvas[j * FBW + i] = v;
}

static void blend(int x, int y, u8 cov, RGB c) {
    if (x < 0 || y < 0 || x >= FBW || y >= FBH || !cov) return;
    u16 d = g_canvas[y * FBW + x];
    int dr = (d & 15) * 17, dg = ((d >> 4) & 15) * 17, db = ((d >> 8) & 15) * 17;
    g_canvas[y * FBW + x] = pack((u8)((c.r * cov + dr * (255 - cov)) / 255), (u8)((c.g * cov + dg * (255 - cov)) / 255),
                                 (u8)((c.b * cov + db * (255 - cov)) / 255));
}

static float ascent_px(float px) {
    int a, d, g;
    stbtt_GetFontVMetrics(&g_font[0], &a, &d, &g);
    return (float)a * stbtt_ScaleForPixelHeight(&g_font[0], px);
}

static void draw_text(float x, float top, float px, const char *s, int len, RGB c) {
    static unsigned char bmp[96 * 96];
    float base = top + ascent_px(px);
    const char *p = s, *e = s + len;
    while (p < e) {
        u32 cp = u8next(&p);
        const stbtt_fontinfo *f;
        int g;
        if (!find_glyph(cp, &f, &g)) { x += px * 0.5f; continue; }
        float sc = stbtt_ScaleForPixelHeight(f, px);
        int adv, lsb, x0, y0, x1, y1;
        stbtt_GetGlyphHMetrics(f, g, &adv, &lsb);
        stbtt_GetGlyphBitmapBox(f, g, sc, sc, &x0, &y0, &x1, &y1);
        int bw = x1 - x0, bh = y1 - y0;
        if (bw > 0 && bh > 0 && bw <= 96 && bh <= 96) {
            memset(bmp, 0, (size_t)(bw * bh));
            stbtt_MakeGlyphBitmap(f, bmp, bw, bh, bw, sc, sc, g);
            for (int j = 0; j < bh; j++)
                for (int i = 0; i < bw; i++) blend((int)x + x0 + i, (int)base + y0 + j, bmp[j * bw + i], c);
        }
        x += (float)adv * sc;
    }
}

static float draw_lines(const Line *L, int n, float x, float y, float lh, float px, RGB c, int center_w) {
    for (int i = 0; i < n; i++) {
        float lx = center_w ? x + ((float)center_w - L[i].w) / 2 : x;
        draw_text(lx, y, px, L[i].s, L[i].len, c);
        y += lh;
    }
    return y;
}

typedef struct {
    const char *title, *body;
    const PopupBtn *btns;
    int nbtns, def, sel, secs_left;
} View;

static void render(const View *v) {
    const RGB BG = {0x1f, 0x23, 0x2d}, EDGE = {0x4a, 0x9e, 0xff}, WHITE = {0xff, 0xff, 0xff}, GREY = {0xb0, 0xb6, 0xc2};
    const RGB BTN = {0x3a, 0x40, 0x4e}, BTN_SEL = {0x2f, 0x7d, 0xf0};
    fill_rect(0, 0, FBW, FBH, EDGE);
    fill_rect(3, 3, FBW - 6, FBH - 6, BG);

    Line L[MAX_LINES];
    int n = wrap(v->title, 28, FBW - 48, L);
    if (n > 2) n = 2;
    draw_lines(L, n, 24, 16, 36, 28, WHITE, 0);
    fill_rect(24, 16 + n * 36 + 4, FBW - 48, 2, EDGE);

    float body_top = (float)(16 + n * 36 + 16), body_bottom = 250;
    static const float sizes[3] = {22, 18, 15};
    int bn = 0;
    float bpx = sizes[2];
    for (int k = 0; k < 3; k++) {
        bpx = sizes[k];
        bn = wrap(v->body, bpx, FBW - 48, L);
        if ((float)bn * bpx * 1.4f <= body_bottom - body_top) break;
    }
    int maxl = (int)((body_bottom - body_top) / (bpx * 1.4f));
    if (bn > maxl) bn = maxl > 0 ? maxl : 1;
    draw_lines(L, bn, 24, body_top, bpx * 1.4f, bpx, GREY, 0);

    int nb = v->nbtns, gap = 12, bw = (FBW - 48 - gap * (nb - 1)) / nb, by = 262, bh = 60;
    float lpx = nb > 3 ? 17 : 20;
    for (int i = 0; i < nb; i++) {
        int bx = 24 + i * (bw + gap);
        fill_rect(bx, by, bw, bh, i == v->sel ? BTN_SEL : BTN);
        char label[320];
        if (i == v->def && v->secs_left >= 0) snprintf(label, sizeof label, "%s (%d)", v->btns[i].label, v->secs_left);
        else snprintf(label, sizeof label, "%s", v->btns[i].label);
        int ln = wrap(label, lpx, (float)bw - 16, L);
        if (ln > 2) ln = 2;
        float lh = lpx * 1.3f, ty = (float)by + ((float)bh - lh * (float)ln) / 2 - 1;
        draw_lines(L, ln, (float)bx + 8, ty, lh, lpx, WHITE, bw - 16);
    }
    static const char hint[] = "\xe2\x97\x80 \xe2\x96\xb6 \xe9\x80\x89\xe6\x8b\xa9    A \xe7\xa1\xae\xe5\xae\x9a    B \xe9\xbb\x98\xe8\xae\xa4"; /* ◀ ▶ 选择  A 确定  B 默认 */
    float hw = measure(hint, hint + strlen(hint), 14);
    draw_text(((float)FBW - hw) / 2, 332, 14, hint, (int)strlen(hint), GREY);
}

/* ---------------- input blocking (libtesla requestForeground) ---------------- */

static Result hidsys_enable_input(int enable, u64 aruid) {
    const struct { u8 permit; u64 aruid; } in = {(u8)(enable != 0), aruid};
    return serviceDispatchIn(hidsysGetServiceSession(), 503, in);
}

/* Newer HOS (libultrahand v2.5.4, libtesla/source/tesla.cpp hlp::requestForeground, commit 449ef09): the Shop (eShop)
 * library applet can run as systemWeb 0x0100000000001042, outside the legacy 0x1000..0x101F applet range, and kept
 * receiving input. Not version-gated upstream (pmdmnt just fails when it is not running), so not gated here either. */
#define SYSTEMWEB_PROGRAM_ID 0x0100000000001042ULL

static u64 g_blocked[0x20 + 2];
static int g_nblocked;

static void block_input(int block) {
    if (block) {
        g_nblocked = 0;
        for (u64 prog = 0x0100000000001000ULL; prog < 0x0100000000001020ULL; prog++) {
            u64 pid = 0;
            if (R_SUCCEEDED(pmdmntGetProcessId(&pid, prog)) && pid) {
                hidsys_enable_input(0, pid);
                g_blocked[g_nblocked++] = pid;
            }
        }
        {
            u64 pid = 0;
            if (R_SUCCEEDED(pmdmntGetProcessId(&pid, SYSTEMWEB_PROGRAM_ID)) && pid) {
                hidsys_enable_input(0, pid);
                g_blocked[g_nblocked++] = pid;
            }
        }
        u64 apid = 0;
        if (R_SUCCEEDED(pmdmntGetApplicationProcessId(&apid)) && apid) {
            hidsys_enable_input(0, apid);
            g_blocked[g_nblocked++] = apid;
        }
        hidsys_enable_input(1, 0); /* ourselves */
    } else {
        for (int i = 0; i < g_nblocked; i++) hidsys_enable_input(1, g_blocked[i]);
        g_nblocked = 0;
        /* anything that appeared meanwhile */
        for (u64 prog = 0x0100000000001000ULL; prog < 0x0100000000001020ULL; prog++) {
            u64 pid = 0;
            if (R_SUCCEEDED(pmdmntGetProcessId(&pid, prog)) && pid) hidsys_enable_input(1, pid);
        }
        {
            u64 pid = 0;
            if (R_SUCCEEDED(pmdmntGetProcessId(&pid, SYSTEMWEB_PROGRAM_ID)) && pid) hidsys_enable_input(1, pid);
        }
        u64 apid = 0;
        if (R_SUCCEEDED(pmdmntGetApplicationProcessId(&apid)) && apid) hidsys_enable_input(1, apid);
        hidsys_enable_input(1, 0);
    }
}

/* ---------------- layer ---------------- */

static Result layer_stack_add(ViLayer *layer, ViLayerStack stack) {
    const struct { u32 stack; u64 layer_id; } in = {(u32)stack, layer->layer_id};
    return serviceDispatchIn(viGetSession_IManagerDisplayService(), 6000, in);
}

int popup_show(const char *title, const char *body, const PopupBtn *btns, int nbtns, int def, int timeout_s) {
    if (nbtns < 1) return 0;
    if (def < 0 || def >= nbtns) def = 0;
    if (timeout_s <= 0) timeout_s = 30;
    if (nbtns > 4) nbtns = 4;

    ViDisplay display;
    ViLayer layer;
    NWindow win;
    Framebuffer fb;
    Event vsync;
    int st_vi = 0, st_disp = 0, st_layer = 0, st_win = 0, st_fb = 0, st_vsync = 0, blocked = 0;
    int result = def, ok = 0;
    Result rc;
    u64 layer_id = 0;

    if (!load_fonts()) { ssh_log(3, "popup: no fonts"); return def; }

    rc = viInitialize(ViServiceType_Manager);
    if (R_FAILED(rc)) { log_rc("viInitialize", rc); return def; }
    st_vi = 1;
    if (R_FAILED(rc = viOpenDefaultDisplay(&display))) { log_rc("viOpenDefaultDisplay", rc); goto out; }
    st_disp = 1;
    if (R_SUCCEEDED(viGetDisplayVsyncEvent(&display, &vsync))) st_vsync = 1;
    if (R_FAILED(rc = viCreateManagedLayer(&display, (ViLayerFlags)0, 0, &layer_id))) { log_rc("viCreateManagedLayer", rc); goto out; }
    if (R_FAILED(rc = viCreateLayer(&display, &layer))) { log_rc("viCreateLayer", rc); goto out; }
    st_layer = 1;
    viSetLayerScalingMode(&layer, ViScalingMode_FitToLayer);
    s32 z = 0;
    if (R_SUCCEEDED(viGetZOrderCountMax(&display, &z)) && z > 0) viSetLayerZ(&layer, z);
    static const ViLayerStack stacks[] = {ViLayerStack_Default, ViLayerStack_Screenshot, ViLayerStack_Recording, ViLayerStack_Arbitrary,
                                          ViLayerStack_LastFrame, ViLayerStack_Null, ViLayerStack_ApplicationForDebug, ViLayerStack_Lcd};
    for (unsigned i = 0; i < sizeof stacks / sizeof stacks[0]; i++) {
        rc = layer_stack_add(&layer, stacks[i]);
        if (R_FAILED(rc) && i == 0) { log_rc("add layer to default stack", rc); goto out; }
    }
    viSetLayerSize(&layer, LAYER_W, LAYER_H);
    viSetLayerPosition(&layer, LAYER_X, LAYER_Y);
    if (R_FAILED(rc = nwindowCreateFromLayer(&win, &layer))) { log_rc("nwindowCreateFromLayer", rc); goto out; }
    st_win = 1;
    if (R_FAILED(rc = framebufferCreate(&fb, &win, FBW, FBH, PIXEL_FORMAT_RGBA_4444, 2))) { log_rc("framebufferCreate", rc); goto out; }
    st_fb = 1;
    if (R_FAILED(rc = framebufferMakeLinear(&fb))) { log_rc("framebufferMakeLinear", rc); goto out; }

    padConfigureInput(8, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeAny(&pad);
    padUpdate(&pad);

    block_input(1);
    blocked = 1;

    View v = {title, body, btns, nbtns, def, def, timeout_s};
    u64 start = ssh_monotonic_ms();
    u64 grace_until = start + 500; /* ignore the button that may still be held from the game */
    int last_secs = -2, last_sel = -2, frames = 0;
    for (;;) {
        padUpdate(&pad);
        u64 down = padGetButtonsDown(&pad);
        u64 now = ssh_monotonic_ms();
        int secs = timeout_s - (int)((now - start) / 1000);
        if (secs <= 0) { result = def; ok = 1; break; }
        if (now >= grace_until) {
            if (down & (HidNpadButton_Left | HidNpadButton_StickLLeft | HidNpadButton_StickRLeft)) v.sel = (v.sel + nbtns - 1) % nbtns;
            if (down & (HidNpadButton_Right | HidNpadButton_StickLRight | HidNpadButton_StickRRight)) v.sel = (v.sel + 1) % nbtns;
            if (down & HidNpadButton_A) { result = v.sel; ok = 1; break; }
            if (down & HidNpadButton_B) { result = def; ok = 1; break; }
        }
        if (secs != last_secs || v.sel != last_sel) {
            v.secs_left = secs;
            render(&v);
            last_secs = secs;
            last_sel = v.sel;
        }
        u32 stride = 0;
        u8 *buf = framebufferBegin(&fb, &stride);
        if (!buf) { ssh_log(3, "popup: framebufferBegin failed"); break; }
        for (int y = 0; y < FBH; y++) memcpy(buf + (size_t)y * stride, &g_canvas[y * FBW], FBW * 2);
        framebufferEnd(&fb);
        frames++;
    }
    if (!ok) result = def;
    {
        char l[96];
        snprintf(l, sizeof l, "popup: '%s' -> %s (%d frames)", title, btns[result].id, frames);
        ssh_log(1, l);
    }

out:
    if (blocked) block_input(0);
    if (st_fb) framebufferClose(&fb);
    if (st_win) nwindowClose(&win);
    if (st_layer) viDestroyManagedLayer(&layer);
    if (st_vsync) eventClose(&vsync);
    if (st_disp) viCloseDisplay(&display);
    if (st_vi) viExit();
    return result;
}
