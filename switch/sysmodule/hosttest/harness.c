/* SaveSquirrel sysmodule host harness: runs the real sysmodule loop (source/app.c, sync.c, saves.c, json.c) and the real
 * Rust core on a pthread with the console's main-thread stack size, a capped heap, and scripted world/popup/process
 * fakes. Usage: hosttest --root DIR --script FILE --stack BYTES --heap BYTES [--stack-fill] */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include "alloc.h"
#include "ht.h"
#include "../source/app.h"
#include "../source/sync.h"

#ifndef MAP_ANON
#define MAP_ANON MAP_ANONYMOUS
#endif
#if defined(__has_feature)
#if __has_feature(address_sanitizer)
#define HT_ASAN 1
#endif
#endif

static size_t g_stack, g_heap;
static char *g_stack_lo;       /* lowest usable byte of the thread stack */
static size_t g_guard = 65536;
static char *g_guard_lo;
static const char *g_script, *g_root;
static int g_rc;
static int g_failed_cmds;
static size_t g_mark_live;
static char g_marks[256];

/* ---- stack overflow reporting (no ASan: ASan reports its own) ---- */
#ifndef HT_ASAN
static void on_fault(int sig, siginfo_t *si, void *uc) {
    (void)uc;
    char *a = (char *)si->si_addr;
    const char *kind = (a >= g_guard_lo && a < g_guard_lo + g_guard + 4096) ? "STACK OVERFLOW" : "CRASH";
    char msg[256];
    int n = snprintf(msg, sizeof msg, "HT %s: signal %d fault address %p (stack %zu bytes at %p)\n", kind, sig, (void *)a, g_stack, (void *)g_stack_lo);
    if (write(2, msg, (size_t)n) < 0) {}
    _exit(!strcmp(kind, "STACK OVERFLOW") ? 139 : 134);
}
#endif

static void install_fault_handlers(void) {
#ifndef HT_ASAN
    static char alt[65536];
    stack_t ss = {.ss_sp = alt, .ss_size = sizeof alt, .ss_flags = 0};
    sigaltstack(&ss, NULL);
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_fault;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);
#endif
}

/* ---- script ---- */
static void fail(const char *fmt, const char *a) {
    fprintf(stderr, "HT SCRIPT ERROR: ");
    fprintf(stderr, fmt, a);
    fputc('\n', stderr);
    g_failed_cmds++;
}

static AppLoop g_loop;
static int g_booted;

static void write_cmd(const char *line) {
    static int seq;
    char p[128];
    mkdir("sdmc:/config", 0755);
    mkdir("sdmc:/config/SaveSquirrel", 0755);
    mkdir("sdmc:/config/SaveSquirrel/cmd", 0755);
    snprintf(p, sizeof p, "sdmc:/config/SaveSquirrel/cmd/%06d.cmd", ++seq);
    FILE *f = fopen(p, "w");
    if (f) { fprintf(f, "%s\n", line); fclose(f); }
}

static void run_line(char *ln) {
    char *save, *w[8];
    int n = 0;
    for (char *t = strtok_r(ln, " \t", &save); t && n < 8; t = strtok_r(NULL, " \t", &save)) w[n++] = t;
    if (n == 0 || w[0][0] == '#') return;
    const char *c = w[0];
    if (!strcmp(c, "world.user") && n >= 3) {
        FILE *f = fopen("world/users.txt", "a");
        if (f) { fprintf(f, "%s %s\n", w[1], w[2]); fclose(f); }
    } else if (!strcmp(c, "world.title") && n >= 3) {
        FILE *f = fopen("world/titles.txt", "a");
        if (f) { fprintf(f, "%s %s\n", w[1], w[2]); fclose(f); }
    } else if (!strcmp(c, "world.lastuser") && n >= 2) {
        FILE *f = fopen("world/lastuser", "w");
        if (f) { fprintf(f, "%s\n", w[1]); fclose(f); }
    } else if (!strcmp(c, "world.nickname") && n >= 2) {
        FILE *f = fopen("world/nickname", "w");
        if (f) { fprintf(f, "%s\n", w[1]); fclose(f); }
    } else if (!strcmp(c, "world.fw") && n >= 4) {
        ht_fw_major = atoi(w[1]); ht_fw_minor = atoi(w[2]); ht_fw_micro = atoi(w[3]);
    } else if (!strcmp(c, "world.relaunch") && n >= 2) {
        ht_relaunch_ok = !strcmp(w[1], "ok");
    } else if (!strcmp(c, "save.write") && n >= 6) { /* uid tid path size seed */
        if (ht_world_write(w[1], w[2], w[3], atol(w[4]), (unsigned)atol(w[5])) != 0) fail("save.write failed: %s", w[3]);
    } else if (!strcmp(c, "save.rm") && n >= 4) {
        ht_world_rm(w[1], w[2], w[3]);
    } else if (!strcmp(c, "save.commit") && n >= 3) {
        ht_world_commit(w[1], w[2]);
    } else if (!strcmp(c, "boot")) {
        app_init();
        g_booted = 1;
    } else if (!strcmp(c, "button") && n >= 2) {
        ht_fake_push_button(w[1]);
    } else if (!strcmp(c, "launch") && n >= 2) {
        ht_fake_launch(strtoull(w[1], NULL, 16));
    } else if (!strcmp(c, "wake")) { /* what main.c does when its 100 ms nap took >= 10 s */
        sync_on_wake();
    } else if (!strcmp(c, "quit")) {
        ht_fake_quit();
    } else if (!strcmp(c, "cmd")) { /* rest of line */
        char *rest = w[1] ? w[1] : "";
        /* re-join the words */
        char line[512] = "";
        for (int i = 1; i < n; i++) { if (i > 1) strcat(line, " "); strncat(line, w[i], sizeof line - strlen(line) - 2); }
        (void)rest;
        write_cmd(line);
    } else if (!strcmp(c, "step")) {
        int k = n >= 2 ? atoi(w[1]) : 1;
        if (!g_booted) { fail("step before boot%s", ""); return; }
        for (int i = 0; i < k; i++) {
            g_loop.next_cmd = 0; /* poll cmd/ every step (the loop's 1 s gate is real time) */
            app_step(&g_loop);
        }
    } else if (!strcmp(c, "wait") && n >= 2) { /* real time: run the loop every 250 ms for N seconds (play time) */
        if (!g_booted) { fail("wait before boot%s", ""); return; }
        int secs = atoi(w[1]);
        for (int i = 0; i < secs * 4; i++) {
            g_loop.next_cmd = 0;
            app_step(&g_loop);
            usleep(250000);
        }
    } else if (!strcmp(c, "mark")) { /* remember live heap (after a warm-up round) */
        g_mark_live = ht_mem_live();
    } else if (!strcmp(c, "memcheck") && n >= 2) { /* live heap may not have grown by more than N bytes since mark */
        long grow = (long)ht_mem_live() - (long)g_mark_live;
        char m[96];
        snprintf(m, sizeof m, "memcheck growth=%ld limit=%s", grow, w[1]);
        strncat(g_marks, m, sizeof g_marks - strlen(g_marks) - 2);
        strncat(g_marks, ";", sizeof g_marks - strlen(g_marks) - 1);
        if (grow > atol(w[1])) { fprintf(stderr, "HT FAIL: heap grew %ld bytes (limit %s)\n", grow, w[1]); g_failed_cmds++; }
    } else if (!strcmp(c, "resetpeak")) {
        ht_mem_reset_peak();
    } else {
        fail("unknown script command '%s'", c);
    }
}

static void run_script(void) {
    FILE *f = fopen(g_script, "r");
    if (!f) { fail("cannot open script %s", g_script); return; }
    char ln[1024];
    while (fgets(ln, sizeof ln, f)) {
        ln[strcspn(ln, "\r\n")] = 0;
        char *p = ln;
        while (*p == ' ' || *p == '\t') p++;
        if (*p == '#' || !*p) continue;
        run_line(p);
    }
    fclose(f);
}

static void *thread_main(void *arg) {
    (void)arg;
    install_fault_handlers();
#ifndef HT_ASAN
    memset(g_stack_lo, 0xA5, g_stack - 8192); /* watermark (top 8 KB left alone: we are using it) */
#endif
    run_script();
    return NULL;
}

int main(int argc, char **argv) {
    int stack_set = 0, heap_set = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--root") && i + 1 < argc) g_root = argv[++i];
        else if (!strcmp(argv[i], "--script") && i + 1 < argc) g_script = argv[++i];
        else if (!strcmp(argv[i], "--stack") && i + 1 < argc) { g_stack = (size_t)strtoull(argv[++i], NULL, 0); stack_set = 1; }
        else if (!strcmp(argv[i], "--heap") && i + 1 < argc) { g_heap = (size_t)strtoull(argv[++i], NULL, 0); heap_set = 1; }
    }
    if (!g_root || !g_script || !stack_set || !heap_set || g_stack < 16384 || g_heap < 65536) {
        fprintf(stderr, "usage: hosttest --root DIR --script FILE --stack BYTES --heap BYTES (limits are mandatory: parsed from perms.json / main.c)\n");
        return 2;
    }
    char *script_abs = realpath(g_script, NULL);
    if (!script_abs) { perror("script"); return 2; }
    g_script = script_abs;
    mkdir(g_root, 0755);
    if (chdir(g_root) != 0) { perror("chdir root"); return 2; }
    ht_world_init();
    remove("popups.jsonl");
    remove("calls.jsonl");

    /* thread stack with a guard region below it */
    size_t pg = (size_t)sysconf(_SC_PAGESIZE);
    g_stack = (g_stack + pg - 1) & ~(pg - 1);
    char *m = mmap(NULL, g_stack + g_guard, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (m == MAP_FAILED) { perror("mmap stack"); return 2; }
    mprotect(m, g_guard, PROT_NONE);
    g_guard_lo = m;
    g_stack_lo = m + g_guard;
    pthread_attr_t at;
    pthread_attr_init(&at);
    if (pthread_attr_setstack(&at, g_stack_lo, g_stack) != 0) { fprintf(stderr, "pthread_attr_setstack failed\n"); return 2; }

    ht_mem_set_cap(g_heap);
    pthread_t th;
    if (pthread_create(&th, &at, thread_main, NULL) != 0) { fprintf(stderr, "pthread_create failed\n"); return 2; }
    pthread_join(th, NULL);

    long peak_stack = -1;
#ifndef HT_ASAN
    {
        size_t used_from = 0;
        const unsigned char *s = (const unsigned char *)g_stack_lo;
        size_t lim = g_stack - 8192;
        while (used_from < lim && s[used_from] == 0xA5) used_from++;
        peak_stack = (long)(g_stack - used_from);
    }
#endif
    size_t freq, flive;
    ht_mem_first_fail(&freq, &flive);
    printf("HT_RESULT {\"stack_limit\":%zu,\"stack_peak\":%ld,\"heap_limit\":%zu,\"heap_peak\":%zu,\"heap_live\":%zu,\"live_blocks\":%zu,"
           "\"alloc_failures\":%zu,\"first_fail_req\":%zu,\"first_fail_live\":%zu,\"popups_unscripted\":%d,\"popup_errors\":%d,"
           "\"script_errors\":%d,\"marks\":\"%s\",\"asan\":%d}\n",
           g_stack, peak_stack, g_heap, ht_mem_peak(), ht_mem_live(), ht_mem_nlive(), ht_mem_nfail(), freq, flive,
           ht_fake_unscripted(), ht_fake_errors(), g_failed_cmds, g_marks,
#ifdef HT_ASAN
           1
#else
           0
#endif
    );
    fflush(stdout);
    return g_failed_cmds || ht_fake_errors() || ht_mem_nfail() ? 1 : g_rc;
}
