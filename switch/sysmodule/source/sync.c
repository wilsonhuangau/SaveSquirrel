#include "sync.h"

#include <dirent.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "host.h"
#include "json.h"
#include "popup.h"
#include "proc.h"
#include "play.h"
#include "saves.h"
#include "savesync_core.h"

#define MAX_QUEUE 32

typedef struct {
    char op[16];
    char uid[33];
    char title[17];
    int rev, force;
} Followup;

static SsCore *g_core;
SsCore *sync_core(void) { return g_core; }
static u64 g_next_idle;     /* ssh_monotonic_ms() deadline; IDLE_NEVER = only on request */
/* No periodic idle passes (they kept the console from reaching sleep from the HOME menu).
   An idle pass runs at boot, after each wake from sleep and on request (overlay
   sync/pair/config); games are synced by the launch/exit flows. Boot and wake passes are
   retried while the server cannot be reached (Wi-Fi is still connecting). */
#define IDLE_NEVER (~0ULL)
#define RETRY_MS 60000
#define BOOT_TRIES 15       /* ~15 minutes of retries while the network comes up */
#ifdef __HOSTTEST__
#define WAKE_DELAY_MS 0
#else
#define WAKE_DELAY_MS 10000 /* Wi-Fi reconnects after a wake */
#endif
#define WAKE_TRIES 5
static int g_retries_left = BOOT_TRIES;
static u64 g_next_open;     /* retry ss_open */
static int g_configured;
static int g_pair_pending;  /* pair_code= in config.ini, waiting for the network */
static u64 g_next_pair;
static char g_devnick[48];
static int g_registered;
static Followup g_queue[MAX_QUEUE];
static int g_nqueue;

static void slog(int lvl, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
static void slog(int lvl, const char *fmt, ...) {
    char b[256];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(b, sizeof b, fmt, ap);
    va_end(ap);
    ssh_log(lvl, b);
}

static JVal *take(char *s) { /* parse + release the core's string */
    JVal *v = json_parse(s);
    ss_free(s);
    return v;
}

/* Reads configured / pair state from ss_status (core owns config.ini). idle_interval is no
   longer used: there are no periodic idle passes. */
static void read_config(void) {
    JVal *st = take(ss_status(g_core));
    g_configured = json_bool(json_get(st, "configured"), 0);
    const JVal *c = json_get(st, "config");
    g_pair_pending = json_bool(json_get(c, "pair_code_pending"), 0);
    json_free(st);
}

static void send_device_default(void) {
    if (!g_core || !g_devnick[0]) return;
    char line[96];
    snprintf(line, sizeof line, "device_default %s", g_devnick);
    ss_free(ss_command(g_core, line));
}

void sync_set_device_default(const char *nick) {
    size_t n = 0;
    for (; *nick && n < 32; nick++) {
        unsigned char c = (unsigned char)*nick;
        if (c < 0x20 || c == 0x7f || c == '/') continue;
        if (c == ' ' && n == 0) continue; /* trim */
        g_devnick[n++] = (char)c;
    }
    while (n && g_devnick[n - 1] == ' ') n--;
    g_devnick[n] = 0;
    send_device_default();
}

static void try_open(void) {
    g_core = ss_open(SS_DIR, SS_DIR "/config.ini");
    if (!g_core) {
        ssh_log(3, "ss_open failed (missing/invalid config.ini?); retrying in 30 s");
        g_next_open = ssh_monotonic_ms() + 30000;
    } else {
        ssh_log(1, "core opened");
        g_next_idle = 0;
        g_registered = 0;
        send_device_default();
        read_config(); /* configured/idle_interval known before the first idle pass (a game may already be running) */
    }
}

int sync_init(void) {
    ssh_mkdir("sdmc:/config");
    /* Renamed from SaveSyncNX: keep the pairing token, state and logs. rename() fails harmlessly
       when the old folder is gone or the new one already exists. */
    rename("sdmc:/config/SaveSyncNX", SS_DIR);
    remove("sdmc:/switch/.overlays/SaveSyncNX.ovl"); /* the pre-rename overlay; SaveSquirrel.ovl replaces it */
    ssh_mkdir(SS_DIR);
    ssh_mkdir(SS_DIR "/cmd");
    ssh_set_log_file(SS_DIR "/log.txt");
    ssh_log(1, "SaveSquirrel sysmodule starting");
    try_open();
    return g_core ? 0 : -1;
}

/* ---------------- scan ---------------- */

static void scan_one(const SaveEntry *e) {
    if (saves_mount(e) != 0) return;
    char *sj = saves_json(e, 1, NULL);
    JVal *r = sj ? take(ss_scan(g_core, sj, e->commit_id)) : NULL;
    saves_unmount();
    if (!json_bool(json_get(r, "ok"), 0)) slog(2, "scan %s/%s failed: %s", e->uid, e->title, json_gets(r, "error", "?"));
    json_free(r);
    free(sj);
}

/* Enumerate and scan every save whose commit_id changed. Never mounts while an application runs. */
static int scan_all(SaveList *L) {
    if (saves_enumerate(L) != 0) return -1;
    int scanned = 0;
    for (int i = 0; i < L->n; i++) {
        const SaveEntry *e = &L->v[i];
        if (!e->has_extra || !ss_needs_scan(g_core, e->uid, e->title, e->commit_id)) continue;
        if (proc_app(NULL, NULL)) { ssh_log(1, "scan aborted: application started"); break; }
        scan_one(e);
        scanned++;
    }
    if (scanned) slog(1, "scanned %d save(s) of %d", scanned, L->n);
    return 0;
}

/* After we wrote/uploaded a save its commit_id changed: refresh the scan cache. */
static void rescan(const char *uid, const char *title) {
    SaveList L;
    if (saves_enumerate(&L) != 0) return;
    const SaveEntry *e = saves_find(&L, uid, title);
    if (e && e->has_extra) scan_one(e);
    saves_free(&L);
}

/* ---------------- actions ---------------- */

static void info(const char *title, const char *body) {
    PopupBtn b = {"ok", "\xe7\xa1\xae\xe5\xae\x9a"}; /* 确定 */
    popup_show(title, body, &b, 1, 0, 30);
}

/* Shows the decision's prompt. Returns a malloc'd button id, or NULL for "do nothing". */
static char *choose(const JVal *d, const char *what) {
    const char *action = json_gets(d, "action", "none");
    if (!strcmp(action, "none") || !g_configured) return NULL;
    slog(1, "%s decision: %s (%s)", what, action, json_gets(d, "reason", ""));
    if (!strcmp(action, "error") || !strcmp(action, "blocked")) {
        const char *err = json_gets(d, "error", "");
        if (*err) slog(2, "%s", err);
    }
    if (json_bool(json_get(d, "auto"), 0)) {
        if (!strcmp(action, "update")) return strdup("update");
        if (!strcmp(action, "upload")) return strdup("upload");
        return NULL;
    }
    const JVal *pr = json_get(d, "prompt");
    const JVal *bl = json_get(pr, "buttons");
    if (!pr || pr->type != J_OBJ || !bl || bl->type != J_ARR || bl->count < 1) return NULL;
    PopupBtn btns[4];
    int nb = bl->count > 4 ? 4 : bl->count, def = 0;
    const char *defid = json_gets(pr, "default", "");
    for (int i = 0; i < nb; i++) {
        const JVal *b = json_at(bl, i);
        btns[i].id = json_gets(b, "id", "ok");
        btns[i].label = json_gets(b, "label", btns[i].id);
        if (!strcmp(btns[i].id, defid)) def = i;
    }
    int ts = (int)json_num(json_get(pr, "timeout_s"), 30);
    int k = popup_show(json_gets(pr, "title", ""), json_gets(pr, "body", ""), btns, nb, def, ts);
    return strdup(btns[k].id);
}

/* Mount + ss_apply_update + unmount. 1 = ok. *relaunch set from the result. */
static int do_update(const SaveEntry *e, int rev, char *err, size_t errn, int *relaunch) {
    err[0] = 0;
    char *b64 = b64_encode(e->meta, SS_META_SIZE);
    char extra[160];
    if (rev > 0) snprintf(extra, sizeof extra, "\"meta_b64\":\"%s\",\"rev\":%d", b64 ? b64 : "", rev);
    else snprintf(extra, sizeof extra, "\"meta_b64\":\"%s\"", b64 ? b64 : "");
    free(b64);
    if (saves_mount(e) != 0) { snprintf(err, errn, "mount failed"); return 0; }
    char *sj = saves_json(e, 1, extra);
    JVal *r = sj ? take(ss_apply_update(g_core, sj, saves_commit, NULL)) : NULL;
    saves_unmount();
    free(sj);
    int ok = json_bool(json_get(r, "ok"), 0);
    if (!ok) snprintf(err, errn, "%s: %s", json_gets(r, "result", "error"), json_gets(r, "error", ""));
    else if (relaunch) *relaunch = json_bool(json_get(r, "relaunch"), 0);
    slog(ok ? 1 : 3, "apply_update %s/%s -> %s", e->uid, e->title, ok ? "ok" : err);
    json_free(r);
    if (ok) rescan(e->uid, e->title);
    return ok;
}

static int do_upload(const SaveEntry *e, int force, char *err, size_t errn) {
    err[0] = 0;
    if (!e->has_extra) { snprintf(err, errn, "no save metadata"); return 0; }
    char *b64 = b64_encode(e->meta, SS_META_SIZE);
    if (saves_mount(e) != 0) { free(b64); snprintf(err, errn, "mount failed"); return 0; }
    char *sj = saves_json(e, 1, NULL);
    JVal *r = sj ? take(ss_upload(g_core, sj, b64 ? b64 : "", force)) : NULL;
    saves_unmount();
    free(sj);
    free(b64);
    int ok = json_bool(json_get(r, "ok"), 0);
    if (!ok) snprintf(err, errn, "%s: %s", json_gets(r, "result", "error"), json_gets(r, "error", ""));
    slog(ok ? 1 : 3, "upload %s/%s force=%d -> %s", e->uid, e->title, force, ok ? json_gets(r, "result", "ok") : err);
    json_free(r);
    if (ok) rescan(e->uid, e->title);
    return ok;
}

static void policy_always_upload(const SaveEntry *e) {
    char down[16] = "ask";
    JVal *st = take(ss_status(g_core));
    const JVal *arr = json_get(st, "saves");
    for (int i = 0; arr && i < arr->count; i++) {
        const JVal *s = json_at(arr, i);
        if (!strcmp(json_gets(s, "uid", ""), e->uid) && !strcmp(json_gets(s, "title", ""), e->title)) {
            snprintf(down, sizeof down, "%s", json_gets(s, "policy_down", "ask"));
            break;
        }
    }
    json_free(st);
    if (!ss_set_policy(g_core, e->uid, e->title, down, "always")) ssh_log(2, "ss_set_policy failed");
}

/* Buttons that need no stopped game. Returns 1 if it handled `id`. */
static int do_button(const char *id, const SaveEntry *e) {
    char err[200];
    if (!strcmp(id, "skip") || !strcmp(id, "ok")) return 1;
    if (!strcmp(id, "keep_local")) {
        char line[96];
        snprintf(line, sizeof line, "keep_local %s %s", e->uid, e->title);
        ss_free(ss_command(g_core, line));
        return 1;
    }
    int up = !strcmp(id, "upload"), fu = !strcmp(id, "force_upload"), au = !strcmp(id, "always_upload");
    if (up || fu || au) {
        if (au) policy_always_upload(e);
        if (!do_upload(e, fu, err, sizeof err)) {
            char body[256];
            snprintf(body, sizeof body, "%s\n%s", saves_title_name(e->app_id), err);
            info("\xe4\xb8\x8a\xe4\xbc\xa0\xe5\xa4\xb1\xe8\xb4\xa5", body); /* 上传失败 */
        }
        return 1;
    }
    return 0;
}

/* ---------------- launch ---------------- */

int sync_on_launch(u64 tid) {
    if (!g_core) return 0;
    SaveList L;
    if (saves_enumerate(&L) != 0) return 0;
    char title[17];
    snprintf(title, sizeof title, "%016llx", (unsigned long long)tid);

    const SaveEntry *cand[ACC_USER_LIST_SIZE];
    int nc = 0;
    AccountUid last;
    int have_last = R_SUCCEEDED(accountGetLastOpenedUser(&last));
    for (int i = 0; i < L.n && nc < ACC_USER_LIST_SIZE; i++) {
        if (strcmp(L.v[i].title, title)) continue;
        if (have_last && !memcmp(&L.v[i].auid, &last, sizeof last)) { cand[0] = &L.v[i]; nc = 1; break; }
        cand[nc++] = &L.v[i];
    }
    /* if the last opened user has a save it is the only candidate (loop above stops there) */
    slog(1, "launch %s: %d candidate save(s)", title, nc);

    const SaveEntry *todo[ACC_USER_LIST_SIZE];
    int nt = 0, terminated = 0;
    for (int i = 0; i < nc; i++) {
        char *sj = saves_json(cand[i], 0, NULL);
        JVal *d = sj ? take(ss_check_launch(g_core, sj)) : NULL;
        free(sj);
        char *id = d ? choose(d, "launch") : NULL;
        json_free(d);
        if (!id) continue;
        if (!strcmp(id, "update")) todo[nt++] = cand[i];
        else if (!do_button(id, cand[i])) slog(2, "unknown button id '%s'", id);
        free(id);
    }
    if (nt == 0) goto out;

    u64 pid, cur;
    int running = proc_app(&pid, &cur) && cur == tid;
    if (running) {
        if (proc_terminate(tid) != 0) {
            info("\xe6\x97\xa0\xe6\xb3\x95\xe5\x85\xb3\xe9\x97\xad\xe6\xb8\xb8\xe6\x88\x8f", "\xe6\x9c\xaa\xe6\x9b\xb4\xe6\x96\xb0\xe5\xad\x98\xe6\xa1\xa3"); /* 无法关闭游戏 / 未更新存档 */
            goto out;
        }
        terminated = 1;
    }
    int all_ok = 1, relaunch = 1;
    char err[200] = "";
    for (int i = 0; i < nt; i++) {
        int rl = 0;
        if (!do_update(todo[i], 0, err, sizeof err, &rl)) { all_ok = 0; break; }
        relaunch = relaunch && rl;
    }
    if (!all_ok) {
        char body[320];
        snprintf(body, sizeof body, "%s\n%s", saves_title_name(tid), err);
        info("\xe6\x9b\xb4\xe6\x96\xb0\xe5\xad\x98\xe6\xa1\xa3\xe5\xa4\xb1\xe8\xb4\xa5", body); /* 更新存档失败 */
    } else if (terminated && relaunch && proc_relaunch(tid) == 0) {
        ssh_log(1, "game relaunched");
    } else {
        info(saves_title_name(tid)[0] ? saves_title_name(tid) : title,
             "\xe5\xb7\xb2\xe6\x9b\xb4\xe6\x96\xb0\xef\xbc\x8c\xe8\xaf\xb7\xe9\x87\x8d\xe6\x96\xb0\xe6\x89\x93\xe5\xbc\x80\xe6\xb8\xb8\xe6\x88\x8f"); /* 已更新，请重新打开游戏 */
    }
out:
    saves_free(&L);
    return terminated;
}

/* ---------------- exit ---------------- */

/* Exited titles whose check_exit has not run yet (uid "" = every user's save). */
typedef struct { u64 tid; char uid[33]; } ExitEnt;
static ExitEnt g_exitq[32];
static int g_nexitq;

static void exitq_push(u64 tid, const char *uid) {
    for (int i = 0; i < g_nexitq; i++)
        if (g_exitq[i].tid == tid && (!g_exitq[i].uid[0] || !strcmp(g_exitq[i].uid, uid))) return; /* dedupe */
    if (g_nexitq == 32) { ssh_log(2, "exit queue full, dropping oldest"); memmove(g_exitq, g_exitq + 1, sizeof g_exitq - sizeof g_exitq[0]); g_nexitq--; }
    g_exitq[g_nexitq].tid = tid;
    snprintf(g_exitq[g_nexitq].uid, sizeof g_exitq[0].uid, "%s", uid);
    g_nexitq++;
}

static void process_exit_queue(void) {
    if (!g_core || g_nexitq == 0 || proc_app(NULL, NULL)) return;
    SaveList L;
    if (scan_all(&L) != 0) return;
    ExitEnt q[32];
    int nq = g_nexitq;
    memcpy(q, g_exitq, sizeof(ExitEnt) * (size_t)nq);
    g_nexitq = 0;
    for (int k = 0; k < nq; k++) {
        char title[17];
        snprintf(title, sizeof title, "%016llx", (unsigned long long)q[k].tid);
        for (int i = 0; i < L.n; i++) {
            const SaveEntry *e = &L.v[i];
            if (strcmp(e->title, title) || (q[k].uid[0] && strcmp(q[k].uid, e->uid))) continue;
            if (proc_app(NULL, NULL)) { /* a game started: keep this save and everything after it */
                exitq_push(q[k].tid, e->uid);
                continue;
            }
            char *sj = saves_json(e, 0, NULL);
            JVal *d = sj ? take(ss_check_exit(g_core, sj)) : NULL;
            free(sj);
            char *id = d ? choose(d, "exit") : NULL;
            json_free(d);
            if (!id) continue;
            if (!strcmp(id, "update")) {
                char err[200];
                if (!do_update(e, 0, err, sizeof err, NULL)) info("\xe6\x9b\xb4\xe6\x96\xb0\xe5\xad\x98\xe6\xa1\xa3\xe5\xa4\xb1\xe8\xb4\xa5", err);
            } else if (!do_button(id, e)) {
                slog(2, "unknown button id '%s'", id);
            }
            free(id);
        }
    }
    saves_free(&L);
}

void sync_on_exit(u64 tid) {
    if (!g_core) return;
    exitq_push(tid, "");
    sleep_ms(1000);
    if (proc_app(NULL, NULL)) { ssh_log(1, "another application started; exit check queued"); return; }
    process_exit_queue();
}

/* ---------------- idle ---------------- */

static void idle_auto_uploads(const SaveList *L) {
    JVal *st = take(ss_status(g_core));
    const JVal *arr = json_get(st, "saves");
    for (int i = 0; arr && i < arr->count; i++) {
        const JVal *s = json_at(arr, i);
        if (strcmp(json_gets(s, "status", ""), "pending_upload") || strcmp(json_gets(s, "policy_up", ""), "always")) continue;
        const SaveEntry *e = saves_find(L, json_gets(s, "uid", ""), json_gets(s, "title", ""));
        if (!e || proc_app(NULL, NULL)) continue;
        char *sj = saves_json(e, 0, NULL);
        JVal *d = sj ? take(ss_check_exit(g_core, sj)) : NULL;
        free(sj);
        if (d && json_bool(json_get(d, "auto"), 0) && !strcmp(json_gets(d, "action", ""), "upload")) {
            char err[200];
            do_upload(e, 0, err, sizeof err);
        }
        json_free(d);
    }
    json_free(st);
}

/* Returns 1 when the server was reached. */
static int idle_pass(void) {
    saves_reload_users();
    if (!g_registered) {
        char *uj = saves_users_json();
        JVal *r = uj ? take(ss_register(g_core, uj)) : NULL;
        g_registered = json_bool(json_get(r, "ok"), 0);
        slog(1, "register users: %s", g_registered ? "ok" : "failed (offline?)");
        json_free(r);
        free(uj);
    }
    SaveList L;
    if (scan_all(&L) != 0) return 0;
    JVal *r = take(ss_refresh(g_core));
    int online = json_bool(json_get(r, "online"), 0) || json_bool(json_get(r, "ok"), 0);
    json_free(r);
    if (online) {
        r = take(ss_prefetch(g_core));
        slog(1, "prefetch: fetched=%d errors=%d", (int)json_num(json_get(r, "fetched"), 0), (int)json_num(json_get(r, "errors"), 0));
        json_free(r);
        idle_auto_uploads(&L);
    }
    saves_free(&L);
    return online;
}

void sync_idle(void) {
    u64 now = ssh_monotonic_ms();
    if (!g_core) {
        if (now >= g_next_open) try_open();
        return;
    }
    process_exit_queue();
    if (g_configured) play_totals_idle();
    if (now < g_next_idle) return;
    read_config();
    if (!g_configured) {
        g_next_idle = now + 5000; /* unconfigured: just watch for pairing */
        /* pair_code= in config.ini (consoles that cannot type a host name): the core pairs in ss_refresh */
        if (g_pair_pending && now >= g_next_pair) {
            g_next_pair = now + 30000;
            JVal *r = take(ss_refresh(g_core));
            json_free(r);
            read_config();
            if (g_configured) { ssh_log(1, "paired from config.ini pair_code"); g_next_idle = 0; }
        }
        return;
    }
    g_next_idle = IDLE_NEVER;
    ssh_log(1, "idle pass");
    if (idle_pass()) g_retries_left = 0;
    else if (g_retries_left > 1) {
        g_retries_left--;
        g_next_idle = ssh_monotonic_ms() + RETRY_MS;
    } else g_retries_left = 0;
}

void sync_on_wake(void) {
    if (!g_core) return;
    ssh_log(1, "woke from sleep: syncing in 10 s");
    g_retries_left = WAKE_TRIES;
    g_next_idle = ssh_monotonic_ms() + WAKE_DELAY_MS;
}

/* ---------------- overlay commands ---------------- */

static void queue_push(const JVal *f) {
    if (g_nqueue >= MAX_QUEUE) { ssh_log(2, "followup queue full"); return; }
    Followup *q = &g_queue[g_nqueue];
    memset(q, 0, sizeof *q);
    snprintf(q->op, sizeof q->op, "%s", json_gets(f, "op", ""));
    snprintf(q->uid, sizeof q->uid, "%s", json_gets(f, "uid", ""));
    snprintf(q->title, sizeof q->title, "%s", json_gets(f, "title", ""));
    q->rev = (int)json_num(json_get(f, "rev"), 0);
    q->force = json_bool(json_get(f, "force"), 0);
    g_nqueue++;
}

static void run_line(const char *line) {
    slog(1, "command: %s", line);
    JVal *r = take(ss_command(g_core, line));
    const JVal *f = json_get(r, "followup");
    if (f && f->type == J_OBJ) queue_push(f);
    read_config(); /* pair/config/unpair take effect for launch/exit decisions even while a game runs (no idle pass then) */
    if (!strncmp(line, "sync", 4) || !strncmp(line, "pair", 4) || !strncmp(line, "config", 6)) g_next_idle = 0; /* run the idle pass now */
    json_free(r);
}

static int cmp_name(const void *a, const void *b) { return strcmp((const char *)a, (const char *)b); }

void sync_poll_commands(void) {
    if (!g_core) return;
    DIR *d = opendir(SS_DIR "/cmd");
    if (!d) return;
    char names[16][64];
    int n = 0;
    struct dirent *de;
    while (n < 16 && (de = readdir(d))) {
        size_t l = strlen(de->d_name);
        if (l > 4 && l < 64 && !strcmp(de->d_name + l - 4, ".cmd")) strcpy(names[n++], de->d_name);
    }
    closedir(d);
    qsort(names, (size_t)n, sizeof names[0], cmp_name);
    for (int i = 0; i < n; i++) {
        char path[200], buf[1024];
        if (strlen(names[i]) > 60) continue;
        snprintf(path, sizeof path, "%s/cmd/%.60s", SS_DIR, names[i]);
        FILE *f = fopen(path, "r");
        size_t len = f ? fread(buf, 1, sizeof buf - 1, f) : 0;
        if (f) fclose(f);
        remove(path);
        buf[len] = 0;
        for (char *save, *ln = strtok_r(buf, "\r\n", &save); ln; ln = strtok_r(NULL, "\r\n", &save)) {
            while (*ln == ' ' || *ln == '\t') ln++;
            if (*ln) run_line(ln);
        }
    }
}

void sync_run_queue(void) {
    if (!g_core || g_nqueue == 0) return;
    SaveList L;
    if (saves_enumerate(&L) != 0) return;
    for (int i = 0; i < g_nqueue; i++) {
        const Followup *q = &g_queue[i];
        const SaveEntry *e = saves_find(&L, q->uid, q->title);
        char err[200];
        if (!e) { slog(2, "followup %s: save %s/%s not found", q->op, q->uid, q->title); continue; }
        if (proc_app(NULL, NULL)) { /* a game started meanwhile: keep the rest queued */
            memmove(g_queue, g_queue + i, sizeof(Followup) * (size_t)(g_nqueue - i));
            g_nqueue -= i;
            saves_free(&L);
            return;
        }
        if (!strcmp(q->op, "apply_update")) do_update(e, q->rev, err, sizeof err, NULL);
        else if (!strcmp(q->op, "upload")) do_upload(e, q->force, err, sizeof err);
        else slog(2, "unknown followup op '%s'", q->op);
    }
    g_nqueue = 0;
    saves_free(&L);
}
