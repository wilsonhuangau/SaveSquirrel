#include "saves.h"
#include "play.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "host.h"
#include "json.h"
#include "proc.h"

static User g_users[ACC_USER_LIST_SIZE];
static int g_nusers;
static int g_nacp_lang = 0; /* NacpLanguage index preferred for titles */

typedef struct { u64 id; char *name; } NameEnt;
static NameEnt *g_names;
static int g_nnames, g_cnames;

static void log_rc(const char *what, Result rc) {
    char l[128];
    snprintf(l, sizeof l, "%s failed: %08x", what, rc);
    ssh_log(2, l);
}

static void hex_bytes(const void *p, size_t n, char *out) {
    static const char H[] = "0123456789abcdef";
    const u8 *b = p;
    for (size_t i = 0; i < n; i++) { out[2 * i] = H[b[i] >> 4]; out[2 * i + 1] = H[b[i] & 15]; }
    out[2 * n] = 0;
}

/* SetLanguage -> index into NacpStruct.lang[] (order: AmE, BrE, Ja, Fr, De, ES419, Es, It, Nl, FrCA, Pt, Ru, Ko, ZhTW, ZhCN) */
static int nacp_lang_for(SetLanguage l) {
    switch (l) {
    case SetLanguage_JA: return 2 /*Japanese*/;
    case SetLanguage_ENUS: return 0 /*AmericanEnglish*/;
    case SetLanguage_ENGB: return 1 /*BritishEnglish*/;
    case SetLanguage_FR: return 3 /*French*/;
    case SetLanguage_FRCA: return 9 /*CanadianFrench*/;
    case SetLanguage_DE: return 4 /*German*/;
    case SetLanguage_IT: return 7 /*Italian*/;
    case SetLanguage_ES: return 6 /*Spanish*/;
    case SetLanguage_ES419: return 5 /*LatinAmericanSpanish*/;
    case SetLanguage_ZHCN: case SetLanguage_ZHHANS: return 14 /*SimplifiedChinese*/;
    case SetLanguage_ZHTW: case SetLanguage_ZHHANT: return 13 /*TraditionalChinese*/;
    case SetLanguage_KO: return 12 /*Korean*/;
    case SetLanguage_NL: return 8 /*Dutch*/;
    case SetLanguage_PT: case SetLanguage_PTBR: return 10 /*Portuguese*/;
    case SetLanguage_RU: return 11 /*Russian*/;
    default: return 0 /*AmericanEnglish*/;
    }
}

int saves_reload_users(void) {
    AccountUid uids[ACC_USER_LIST_SIZE];
    s32 total = 0;
    Result rc = accountListAllUsers(uids, ACC_USER_LIST_SIZE, &total);
    if (R_FAILED(rc)) { log_rc("accountListAllUsers", rc); return 0; }
    User nu[ACC_USER_LIST_SIZE];
    int n = 0;
    for (s32 i = 0; i < total && n < ACC_USER_LIST_SIZE; i++) {
        User *u = &nu[n];
        memset(u, 0, sizeof *u);
        u->auid = uids[i];
        hex_bytes(&uids[i], sizeof(AccountUid), u->uid);
        AccountProfile prof;
        AccountProfileBase base;
        memset(&base, 0, sizeof base);
        if (R_SUCCEEDED(accountGetProfile(&prof, uids[i]))) {
            if (R_SUCCEEDED(accountProfileGet(&prof, NULL, &base))) {
                strncpy(u->nickname, base.nickname, sizeof u->nickname - 1);
            }
            accountProfileClose(&prof);
        }
        if (!u->nickname[0]) snprintf(u->nickname, sizeof u->nickname, "user-%.8s", u->uid);
        n++;
    }
    int changed = n != g_nusers;
    for (int i = 0; !changed && i < n; i++)
        changed = strcmp(nu[i].uid, g_users[i].uid) || strcmp(nu[i].nickname, g_users[i].nickname);
    memcpy(g_users, nu, sizeof(User) * (size_t)n);
    g_nusers = n;
    return changed;
}

int saves_init(void) {
    u64 code = 0;
    SetLanguage sl = SetLanguage_ENUS;
    if (R_SUCCEEDED(setGetSystemLanguage(&code)) && R_SUCCEEDED(setMakeLanguage(code, &sl))) g_nacp_lang = nacp_lang_for(sl);
    saves_reload_users();
    return 0;
}

const User *saves_users(int *n) {
    *n = g_nusers;
    return g_users;
}

const User *saves_find_user(const char *uid) {
    for (int i = 0; i < g_nusers; i++)
        if (!strcmp(g_users[i].uid, uid)) return &g_users[i];
    return NULL;
}

/* ---- title names ---- */

const char *saves_title_name(u64 app_id) {
    for (int i = 0; i < g_nnames; i++)
        if (g_names[i].id == app_id) return g_names[i].name;
    char *name = strdup("");
    NsApplicationControlData *cd = malloc(sizeof *cd);
    u64 actual = 0;
    if (cd && name && R_SUCCEEDED(nsGetApplicationControlData(NsApplicationControlSource_Storage, app_id, cd, sizeof *cd, &actual)) &&
        actual >= sizeof(NacpStruct)) {
        const NacpLanguageEntry *pick = NULL;
        if (g_nacp_lang >= 0 && g_nacp_lang < 16 && cd->nacp.lang[g_nacp_lang].name[0]) pick = &cd->nacp.lang[g_nacp_lang];
        for (int i = 0; !pick && i < 16; i++)
            if (cd->nacp.lang[i].name[0]) pick = &cd->nacp.lang[i];
        if (pick) {
            char *n2 = strndup(pick->name, sizeof pick->name);
            if (n2) { free(name); name = n2; }
        }
        if (actual > sizeof(NacpStruct)) play_save_icon(app_id, cd->icon, (size_t)(actual - sizeof(NacpStruct)));
    }
    free(cd);
    if (!name) return "";
    if (g_nnames == g_cnames) {
        int nc = g_cnames ? g_cnames * 2 : 64;
        NameEnt *t = realloc(g_names, sizeof(NameEnt) * (size_t)nc);
        if (!t) return name; /* leaks one string, never frees */
        g_names = t;
        g_cnames = nc;
    }
    g_names[g_nnames].id = app_id;
    g_names[g_nnames].name = name;
    g_nnames++;
    return name;
}

/* ---- enumeration ---- */

static void put_le(u8 *dst, const void *src, size_t n) { memcpy(dst, src, n); } /* aarch64 is little endian */

static void build_meta(SaveEntry *e, const FsSaveDataExtraData *x) {
    u8 *m = e->meta;
    memset(m, 0, SS_META_SIZE);
    u32 magic = 0x56534B4A;
    put_le(m + 0, &magic, 4);
    m[4] = 1;
    put_le(m + 5, &e->app_id, 8);
    put_le(m + 13, &e->auid, 16);
    /* 29: systemSaveID = 0 */
    m[37] = FsSaveDataType_Account;
    m[38] = x->attr.save_data_rank;
    put_le(m + 39, &x->attr.save_data_index, 2);
    put_le(m + 41, &x->owner_id, 8);
    put_le(m + 49, &x->timestamp, 8);
    put_le(m + 57, &x->flags, 4);
    put_le(m + 61, &x->data_size, 8);
    put_le(m + 69, &x->journal_size, 8);
    put_le(m + 77, &x->commit_id, 8);
    m[85] = FsSaveDataSpaceId_User;
}

int saves_enumerate(SaveList *out) {
    out->v = NULL;
    out->n = 0;
    FsSaveDataInfoReader rd;
    Result rc = fsOpenSaveDataInfoReader(&rd, FsSaveDataSpaceId_User);
    if (R_FAILED(rc)) { log_rc("fsOpenSaveDataInfoReader", rc); return -1; }
    int cap = 0;
    for (;;) {
        FsSaveDataInfo info[16];
        s64 total = 0;
        rc = fsSaveDataInfoReaderRead(&rd, info, 16, &total);
        if (R_FAILED(rc)) { log_rc("fsSaveDataInfoReaderRead", rc); break; }
        if (total <= 0) break;
        for (s64 i = 0; i < total; i++) {
            const FsSaveDataInfo *s = &info[i];
            if (s->save_data_type != FsSaveDataType_Account || s->application_id == 0 || s->save_data_index != 0) continue;
            if (out->n == cap) {
                int nc = cap ? cap * 2 : 32;
                SaveEntry *t = realloc(out->v, sizeof(SaveEntry) * (size_t)nc);
                if (!t) goto done;
                out->v = t;
                cap = nc;
            }
            SaveEntry *e = &out->v[out->n];
            memset(e, 0, sizeof *e);
            e->auid = s->uid;
            hex_bytes(&s->uid, sizeof(AccountUid), e->uid);
            e->app_id = s->application_id;
            snprintf(e->title, sizeof e->title, "%016llx", (unsigned long long)e->app_id);
            e->save_id = s->save_data_id;
            e->index = s->save_data_index;
            e->rank = s->save_data_rank;
            const User *u = saves_find_user(e->uid);
            snprintf(e->nickname, sizeof e->nickname, "%s", u ? u->nickname : "");
            FsSaveDataExtraData x;
            memset(&x, 0, sizeof x);
            rc = fsReadSaveDataFileSystemExtraDataBySaveDataSpaceId(&x, sizeof x, FsSaveDataSpaceId_User, e->save_id);
            if (R_SUCCEEDED(rc)) {
                e->has_extra = 1;
                e->commit_id = x.commit_id;
                e->timestamp = x.timestamp;
                build_meta(e, &x);
            } else {
                log_rc("read save extra data", rc); /* kept without meta: scanned every time, never uploaded */
            }
            out->n++;
        }
    }
done:
    fsSaveDataInfoReaderClose(&rd);
    return 0;
}

void saves_free(SaveList *l) {
    free(l->v);
    l->v = NULL;
    l->n = 0;
}

const SaveEntry *saves_find(const SaveList *l, const char *uid, const char *title) {
    for (int i = 0; i < l->n; i++)
        if (!strcmp(l->v[i].uid, uid) && !strcmp(l->v[i].title, title)) return &l->v[i];
    return NULL;
}

/* ---- mount ---- */

int saves_mount(const SaveEntry *e) {
    if (proc_app(NULL, NULL)) {
        ssh_log(2, "refusing to mount a save while an application is running");
        return -1;
    }
    fsdevUnmountDevice(SS_MOUNT); /* stale mount, ignore result */
    FsSaveDataAttribute attr;
    memset(&attr, 0, sizeof attr);
    attr.application_id = e->app_id;
    attr.uid = e->auid;
    attr.save_data_type = FsSaveDataType_Account;
    attr.save_data_rank = e->rank;
    attr.save_data_index = e->index;
    FsFileSystem fs;
    Result rc = fsOpenSaveDataFileSystem(&fs, FsSaveDataSpaceId_User, &attr);
    if (R_FAILED(rc)) { log_rc("fsOpenSaveDataFileSystem", rc); return -1; }
    if (fsdevMountDevice(SS_MOUNT, fs) < 0) {
        fsFsClose(&fs);
        ssh_log(2, "fsdevMountDevice failed");
        return -1;
    }
    return 0;
}

void saves_unmount(void) { fsdevUnmountDevice(SS_MOUNT); }

int saves_commit(void *ctx) {
    (void)ctx;
    Result rc = fsdevCommitDevice(SS_MOUNT);
    if (R_FAILED(rc)) { log_rc("fsdevCommitDevice", rc); return 0; }
    return 1;
}

/* ---- json ---- */

char *saves_json(const SaveEntry *e, int with_root, const char *extra) {
    SB b;
    sb_init(&b);
    sb_printf(&b, "{\"uid\":\"%s\",\"title\":\"%s\",\"title_name\":", e->uid, e->title);
    sb_json_str(&b, saves_title_name(e->app_id));
    sb_puts(&b, ",\"nickname\":");
    sb_json_str(&b, e->nickname);
    if (with_root) sb_puts(&b, ",\"root\":\"" SS_ROOT "\"");
    if (extra && *extra) {
        sb_puts(&b, ",");
        sb_puts(&b, extra);
    }
    sb_puts(&b, "}");
    return sb_take(&b);
}

char *saves_users_json(void) {
    SB b;
    sb_init(&b);
    sb_puts(&b, "[");
    for (int i = 0; i < g_nusers; i++) {
        sb_printf(&b, "%s{\"uid\":\"%s\",\"nickname\":", i ? "," : "", g_users[i].uid);
        sb_json_str(&b, g_users[i].nickname);
        sb_puts(&b, "}");
    }
    sb_puts(&b, "]");
    return sb_take(&b);
}

char *b64_encode(const u8 *d, size_t n) {
    static const char T[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    char *o = malloc(((n + 2) / 3) * 4 + 1);
    if (!o) return NULL;
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        u32 v = (u32)d[i] << 16 | (i + 1 < n ? (u32)d[i + 1] << 8 : 0) | (i + 2 < n ? d[i + 2] : 0);
        o[j++] = T[v >> 18];
        o[j++] = T[(v >> 12) & 63];
        o[j++] = i + 1 < n ? T[(v >> 6) & 63] : '=';
        o[j++] = i + 2 < n ? T[v & 63] : '=';
    }
    o[j] = 0;
    return o;
}
