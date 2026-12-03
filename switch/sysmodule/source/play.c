/* Play time (DESIGN 9.5): session tracking from the application poll, console totals (pdm) with NACP names, NACP icons. */
#include "play.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "host.h"
#include "json.h"
#include "saves.h"
#include "sync.h"
#include "savesync_core.h"

#define TICK_EVERY_S 30      /* hand accumulated seconds to the core this often */
#define MAX_STEP_S 5         /* a longer gap between loop iterations = sleep, not counted */
/* no hourly refresh: totals only change when a game runs, so once after boot and after each game */
#define TOTALS_NEVER (~0ULL)
#ifdef __HOSTTEST__ /* the host harness runs in seconds, not hours */
#define TOTALS_FIRST_MS 1000
#define TOTALS_AFTER_EXIT_MS 1000
#else
#define TOTALS_FIRST_MS 120000
#define TOTALS_AFTER_EXIT_MS 30000
#endif

static int g_playing;
static u64 g_tid;
static time_t g_start, g_last_wall, g_last_tick;
static long g_acc;           /* seconds not yet handed to the core */
static u64 g_uid_checks[2];  /* ssh_monotonic_ms() deadlines to re-read the launch user */
static u64 g_next_totals;    /* 0 = soon */
static int g_pdm_ok;

static void core_cmd(const char *line) {
    SsCore *c = sync_core();
    if (!c) return;
    char *r = ss_command(c, line);
    if (r) ss_free(r);
}

static void uid_hex(const AccountUid *u, char out[33]) {
    const u8 *b = (const u8 *)u;
    for (int i = 0; i < 16; i++) snprintf(out + i * 2, 3, "%02x", b[i]);
}

static int last_user(char out[33]) {
    AccountUid u;
    if (R_FAILED(accountGetLastOpenedUser(&u))) return 0;
    const u8 *b = (const u8 *)&u;
    int nz = 0;
    for (int i = 0; i < 16; i++) nz |= b[i];
    if (!nz) return 0;
    uid_hex(&u, out);
    return 1;
}

void play_init(int pdm_ok) {
    g_pdm_ok = pdm_ok;
    g_next_totals = ssh_monotonic_ms() + TOTALS_FIRST_MS; /* first totals two minutes after boot */
}

void play_on_start(u64 tid) {
    if (g_playing) play_on_exit();
    g_playing = 1;
    g_tid = tid;
    g_start = g_last_wall = g_last_tick = time(NULL);
    g_acc = 0;
    char uid[33];
    char line[96];
    snprintf(line, sizeof line, "play_begin %s %016llx %lld", last_user(uid) ? uid : "-", (unsigned long long)tid, (long long)g_start);
    core_cmd(line);
    u64 now = ssh_monotonic_ms();
    g_uid_checks[0] = now + 5000;
    g_uid_checks[1] = now + 60000;
}

static void flush_tick(time_t now) {
    if (g_acc <= 0) return;
    char line[64];
    snprintf(line, sizeof line, "play_tick %ld %lld", g_acc, (long long)now);
    core_cmd(line);
    g_acc = 0;
    g_last_tick = now;
}

void play_step(void) {
    if (!g_playing) return;
    time_t now = time(NULL);
    long d = (long)(now - g_last_wall);
    if (d > 0 && d <= MAX_STEP_S) g_acc += d;
    if (d != 0) g_last_wall = now; /* also after a clock jump or sleep */
    if (now - g_last_tick >= TICK_EVERY_S) flush_tick(now);
    u64 m = ssh_monotonic_ms();
    for (int i = 0; i < 2; i++) {
        if (g_uid_checks[i] && m >= g_uid_checks[i]) {
            g_uid_checks[i] = 0;
            char uid[33], line[48];
            if (last_user(uid)) {
                snprintf(line, sizeof line, "play_uid %s", uid);
                core_cmd(line);
            }
        }
    }
}

void play_on_exit(void) {
    if (!g_playing) return;
    time_t now = time(NULL);
    play_step();
    flush_tick(now);
    char line[48];
    snprintf(line, sizeof line, "play_end %lld", (long long)now);
    core_cmd(line);
    g_playing = 0;
    /* the console's own statistics change after a game: refresh them soon */
    g_next_totals = ssh_monotonic_ms() + TOTALS_AFTER_EXIT_MS;
}

/* ---- console totals (pdm) ---- */

typedef struct {
    char *p;
    size_t n, cap;
} Buf;

static int buf_add(Buf *b, const char *s) {
    size_t l = strlen(s);
    if (b->n + l + 1 > b->cap) {
        size_t nc = b->cap ? b->cap * 2 : 4096;
        while (nc < b->n + l + 1) nc *= 2;
        char *t = realloc(b->p, nc);
        if (!t) return -1;
        b->p = t;
        b->cap = nc;
    }
    memcpy(b->p + b->n, s, l + 1);
    b->n += l;
    return 0;
}

void play_totals_idle(void) {
    SsCore *c = sync_core();
    if (!c || !g_pdm_ok) return;
    u64 now = ssh_monotonic_ms();
    if (now < g_next_totals) return;
    g_next_totals = TOTALS_NEVER;

    AccountUid users[ACC_USER_LIST_SIZE];
    s32 nu = 0;
    if (R_FAILED(accountListAllUsers(users, ACC_USER_LIST_SIZE, &nu)) || nu <= 0) return;
    NsApplicationRecord *rec = malloc(sizeof(NsApplicationRecord) * 64);
    if (!rec) return;
    Buf b = {0};
    if (buf_add(&b, "[") != 0) { free(rec); return; }
    int first = 1, n = 0;
    for (s32 off = 0;; off += 64) {
        s32 got = 0;
        if (R_FAILED(nsListApplicationRecord(rec, 64, off, &got)) || got <= 0) break;
        for (s32 i = 0; i < got; i++) {
            for (s32 u = 0; u < nu; u++) {
                PdmPlayStatistics st;
                memset(&st, 0, sizeof st);
                if (R_FAILED(pdmqryQueryPlayStatisticsByApplicationIdAndUserAccountId(rec[i].application_id, users[u], false, &st))) continue;
                if (!st.total_launches || !st.playtime) continue;
                char uid[33], e[256];
                uid_hex(&users[u], uid);
                snprintf(e, sizeof e, "%s{\"uid\":\"%s\",\"title\":\"%016llx\",\"playtime_s\":%llu,\"launches\":%u,\"first\":%llu,\"last\":%llu,\"name\":",
                         first ? "" : ",", uid, (unsigned long long)rec[i].application_id, (unsigned long long)(st.playtime / 1000000000ULL),
                         (unsigned)st.total_launches, (unsigned long long)st.first_timestamp_user, (unsigned long long)st.last_timestamp_user);
                if (buf_add(&b, e) != 0) goto done;
                /* NACP name (cached; also drops the icon): homebrew forwarders and titles with
                   no save never reach the server's library any other way */
                SB nm;
                sb_init(&nm);
                sb_json_str(&nm, saves_title_name(rec[i].application_id));
                sb_puts(&nm, "}");
                int bad = !nm.p || buf_add(&b, nm.p) != 0;
                sb_free(&nm);
                if (bad) goto done;
                first = 0;
                n++;
            }
        }
        if (got < 64) break;
    }
    if (buf_add(&b, "]") == 0) {
        char *r = ss_play_totals(c, b.p);
        if (r) ss_free(r);
        char s[64];
        snprintf(s, sizeof s, "play totals: %d entries", n);
        ssh_log(1, s);
    }
done:
    free(b.p);
    free(rec);
}

/* ---- icons ---- */

void play_save_icon(u64 app_id, const u8 *jpeg, size_t len) {
    if (!jpeg || len < 4 || len > 0x20000 || jpeg[0] != 0xFF || jpeg[1] != 0xD8) return;
    char path[96];
    snprintf(path, sizeof path, SS_DIR "/icons/%016llx.jpg", (unsigned long long)app_id);
    FILE *f = fopen(path, "rb");
    if (f) { fclose(f); return; }
    ssh_mkdir(SS_DIR "/icons");
    f = fopen(path, "wb");
    if (!f) return;
    size_t w = fwrite(jpeg, 1, len, f);
    fclose(f);
    if (w != len) remove(path);
}
