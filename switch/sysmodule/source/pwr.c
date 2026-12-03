/* Sleep recorder (see pwr.h). The psc thread does nothing but get the request, note it in a
 * small ring and acknowledge: no SD card, no network, no locks the main thread can hold, so a
 * busy main loop can never delay the console's sleep. */
#include "pwr.h"

#include <stdio.h>

#include "host.h"

/* An id no system module uses (system ids: 4-56, 61, 101, 127). If another homebrew already
 * registered it, the next one is tried. */
static const u32 k_ids[] = {0x73, 0x74, 0x75};

typedef struct {
    u8 state;
    u32 flags;
    u64 ms; /* ssh_monotonic_ms() when the request arrived */
} Rec;

#define RING 32
static Rec g_ring[RING];
static volatile u32 g_head; /* written by the psc thread only */
static u32 g_tail;          /* main thread only */
static volatile int g_state = PscPmState_Awake;
static PscPmModule g_mod;
static Thread g_thread;
static int g_ok;
static int g_went_deep; /* main thread: a ReadySleep* was seen since the last Awake */

static const char *name(int s) {
    switch (s) {
        case PscPmState_Awake: return "Awake";
        case PscPmState_ReadyAwaken: return "ReadyAwaken (screen off, not asleep yet)";
        case PscPmState_ReadySleep: return "ReadySleep";
        case PscPmState_ReadySleepCritical: return "ReadySleepCritical (entering sleep)";
        case PscPmState_ReadyAwakenCritical: return "ReadyAwakenCritical (waking up)";
        case PscPmState_ReadyShutdown: return "ReadyShutdown";
        default: return "?";
    }
}

static void thread_fn(void *arg) {
    (void)arg;
    for (;;) {
        if (R_FAILED(eventWait(&g_mod.event, UINT64_MAX))) continue;
        PscPmState st;
        u32 flags = 0;
        if (R_FAILED(pscPmModuleGetRequest(&g_mod, &st, &flags))) continue;
        g_state = (int)st;
        u32 h = g_head;
        if (h - g_tail < RING) { /* full: drop the record, never block */
            g_ring[h % RING] = (Rec){(u8)st, flags, ssh_monotonic_ms()};
            __atomic_store_n(&g_head, h + 1, __ATOMIC_RELEASE);
        }
        pscPmModuleAcknowledge(&g_mod, st);
    }
}

int pwr_init(void) {
    if (R_FAILED(pscmInitialize())) {
        ssh_log(2, "sleep recorder: psc:m unavailable; using nap-gap wake detection");
        return 0;
    }
    /* depend on fs: we hear about sleep before the SD card goes down */
    static const u32 deps[] = {PscPmModuleId_Fs};
    Result rc = 0;
    for (unsigned i = 0; i < sizeof k_ids / sizeof k_ids[0]; i++) {
        rc = pscmGetPmModule(&g_mod, (PscPmModuleId)k_ids[i], deps, 1, true);
        if (R_SUCCEEDED(rc)) break;
    }
    if (R_FAILED(rc)) {
        char m[96];
        snprintf(m, sizeof m, "sleep recorder: pscmGetPmModule failed (%08x); using nap-gap wake detection", rc);
        ssh_log(2, m);
        pscmExit();
        return 0;
    }
    /* above the main thread (44) so requests are answered even while it is busy */
    if (R_FAILED(threadCreate(&g_thread, thread_fn, NULL, NULL, 0x2000, 0x2B, -2)) || R_FAILED(threadStart(&g_thread))) {
        ssh_log(2, "sleep recorder: thread failed; using nap-gap wake detection");
        pscPmModuleFinalize(&g_mod);
        pscPmModuleClose(&g_mod);
        pscmExit();
        return 0;
    }
    char m[64];
    snprintf(m, sizeof m, "sleep recorder: psc module 0x%x registered", (unsigned)g_mod.module_id);
    ssh_log(1, m);
    g_ok = 1;
    return 1;
}

int pwr_awake(void) { return !g_ok || g_state == PscPmState_Awake; }
int pwr_can_log(void) { return !g_ok || g_state == PscPmState_Awake || g_state == PscPmState_ReadyAwaken; }

int pwr_drain(void) {
    int out = 0;
    static int s_prev = PscPmState_Awake;
    u32 h = __atomic_load_n(&g_head, __ATOMIC_ACQUIRE);
    static u64 s_sleep_ms; /* when ReadySleepCritical arrived */
    for (; g_tail != h; g_tail++) {
        const Rec *r = &g_ring[g_tail % RING];
        char m[160];
        u64 ago = (ssh_monotonic_ms() - r->ms) / 1000;
        if (r->state == PscPmState_ReadySleepCritical) s_sleep_ms = r->ms;
        if (r->state == PscPmState_ReadyAwakenCritical && s_sleep_ms)
            snprintf(m, sizeof m, "sleep: %s, flags %x, %llu s ago; tick advanced %llu s while asleep", name(r->state), (unsigned)r->flags,
                     (unsigned long long)ago, (unsigned long long)((r->ms - s_sleep_ms) / 1000));
        else
            snprintf(m, sizeof m, "sleep: %s, flags %x, %llu s ago", name(r->state), (unsigned)r->flags, (unsigned long long)ago);
        ssh_log(1, m);
        if (r->state == PscPmState_ReadyAwaken && s_prev == PscPmState_Awake) out |= PWR_SCREEN_OFF;
        if (r->state == PscPmState_ReadySleep || r->state == PscPmState_ReadySleepCritical) g_went_deep = 1;
        if (r->state == PscPmState_Awake) {
            out |= g_went_deep ? (PWR_AWAKE | PWR_WOKE) : PWR_AWAKE;
            g_went_deep = 0;
            s_sleep_ms = 0;
        }
        s_prev = r->state;
    }
    return out;
}
