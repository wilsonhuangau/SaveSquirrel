/* Replacements for popup.c (scripted buttons, recorded prompts) and proc.c (app process, terminate/relaunch). */
#include "ht.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../source/popup.h"
#include "../source/proc.h"

#define MAXQ 64
static char g_q[MAXQ][32];
static int g_qh, g_qt, g_unscripted, g_errors;
uint64_t ht_app_pid, ht_app_tid;
static uint64_t g_pid_seq = 100;
int ht_relaunch_ok;
static FILE *g_popups, *g_calls;

static FILE *open_log(FILE **f, const char *path) {
    if (!*f) *f = fopen(path, "a");
    return *f;
}

void ht_fake_push_button(const char *id) {
    if (g_qt < MAXQ) snprintf(g_q[g_qt++], sizeof g_q[0], "%s", id);
}
int ht_fake_unscripted(void) { return g_unscripted; }
int ht_fake_errors(void) { return g_errors; }

static void jstr(FILE *f, const char *s) {
    fputc('"', f);
    for (; s && *s; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') fprintf(f, "\\%c", c);
        else if (c == '\n') fputs("\\n", f);
        else if (c < 0x20) fprintf(f, "\\u%04x", c);
        else fputc(c, f);
    }
    fputc('"', f);
}

int popup_show(const char *title, const char *body, const PopupBtn *btns, int nbtns, int def, int timeout_s) {
    FILE *f = open_log(&g_popups, "popups.jsonl");
    int pick = def;
    const char *how = "unscripted-default";
    if (g_qh < g_qt) {
        const char *want = g_q[g_qh++];
        how = "scripted";
        if (!strcmp(want, "default")) pick = def;
        else {
            pick = -1;
            for (int i = 0; i < nbtns; i++) if (!strcmp(btns[i].id, want)) pick = i;
            if (pick < 0) { /* scripted button not offered: a test failure, answer the default */
                fprintf(stderr, "HT ERROR: scripted button '%s' not offered by popup '%s'\n", want, title);
                g_errors++;
                pick = def;
                how = "scripted-missing";
            }
        }
    } else {
        g_unscripted++;
    }
    if (f) {
        fputs("{\"title\":", f); jstr(f, title);
        fputs(",\"body\":", f); jstr(f, body);
        fprintf(f, ",\"timeout_s\":%d,\"default\":", timeout_s); jstr(f, btns[def].id);
        fputs(",\"buttons\":[", f);
        for (int i = 0; i < nbtns; i++) { if (i) fputc(',', f); jstr(f, btns[i].id); }
        fputs("],\"picked\":", f); jstr(f, btns[pick].id);
        fputs(",\"how\":", f); jstr(f, how);
        fputs("}\n", f);
        fflush(f);
    }
    return pick;
}

void sleep_ms(int ms) { (void)ms; }

int proc_app(u64 *pid, u64 *tid) {
    if (!ht_app_pid) return 0;
    if (pid) *pid = ht_app_pid;
    if (tid) *tid = ht_app_tid;
    return 1;
}

int proc_terminate(u64 tid) {
    FILE *f = open_log(&g_calls, "calls.jsonl");
    if (f) { fprintf(f, "{\"op\":\"terminate\",\"tid\":\"%016llx\"}\n", (unsigned long long)tid); fflush(f); }
    ht_app_pid = 0;
    return 0;
}

int proc_relaunch(u64 tid) {
    FILE *f = open_log(&g_calls, "calls.jsonl");
    if (f) { fprintf(f, "{\"op\":\"relaunch\",\"tid\":\"%016llx\",\"ok\":%d}\n", (unsigned long long)tid, ht_relaunch_ok); fflush(f); }
    if (!ht_relaunch_ok) return -1;
    ht_app_pid = ++g_pid_seq;
    ht_app_tid = tid;
    return 0;
}

void ht_fake_launch(uint64_t tid) { ht_app_pid = ++g_pid_seq; ht_app_tid = tid; }
void ht_fake_quit(void) { ht_app_pid = 0; }
