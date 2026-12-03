/* SaveSquirrel sysmodule: libnx boilerplate + main loop (DESIGN section 6). */
#include <stdio.h>
#include <string.h>
#include <time.h>

#include <switch.h>

#include "app.h"
#include "proc.h"
#include "pwr.h"
#include "sync.h"
#include "host.h"

extern void __libnx_init_time(void);

#define INNER_HEAP_SIZE 0x600000 /* 6 MB */

u32 __nx_applet_type = AppletType_None;
u32 __nx_fs_num_sessions = 1;
size_t nx_inner_heap_size = INNER_HEAP_SIZE;
char nx_inner_heap[INNER_HEAP_SIZE];

void __libnx_initheap(void) {
    extern char *fake_heap_start;
    extern char *fake_heap_end;
    fake_heap_start = nx_inner_heap;
    fake_heap_end = nx_inner_heap + nx_inner_heap_size;
}

static Result acc_init(void) { return accountInitialize(AccountServiceType_System); }
static Result pl_init(void) { return plInitialize(hosversionAtLeast(16, 0, 0) ? PlServiceType_User : PlServiceType_System); }
static Result sock_init(void) {
    static const SocketInitConfig cfg = {
        .tcp_tx_buf_size = 0x4000,
        .tcp_rx_buf_size = 0x8000,
        .tcp_tx_buf_max_size = 0x10000,
        .tcp_rx_buf_max_size = 0x20000,
        .udp_tx_buf_size = 0x2400,
        .udp_rx_buf_size = 0x2400,
        .sb_efficiency = 1,
        .num_bsd_sessions = 3,
        .bsd_service_type = BsdServiceType_Auto,
    };
    return socketInitialize(&cfg);
}

/* Services may not be registered yet when boot2 starts us: retry for up to 60 s. */
static Result retry(Result (*fn)(void)) {
    Result rc = 0;
    for (int i = 0; i < 120; i++) {
        rc = fn();
        if (R_SUCCEEDED(rc)) return rc;
        svcSleepThread(500000000LL);
    }
    return rc;
}

void __appInit(void) {
    Result rc = smInitialize();
    if (R_FAILED(rc)) diagAbortWithResult(MAKERESULT(Module_Libnx, LibnxError_InitFail_SM));

    rc = setsysInitialize();
    if (R_SUCCEEDED(rc)) {
        SetSysFirmwareVersion fw;
        if (R_SUCCEEDED(setsysGetFirmwareVersion(&fw))) hosversionSet(MAKEHOSVERSION(fw.major, fw.minor, fw.micro));
        setsysExit();
    }

    rc = fsInitialize();
    if (R_FAILED(rc)) diagAbortWithResult(MAKERESULT(Module_Libnx, LibnxError_InitFail_FS));
    fsdevMountSdmc();

    if (R_SUCCEEDED(timeInitialize())) {
        __libnx_init_time();
        timeExit();
    }

    /* every service we use; a missing one is fatal (nothing useful can be done without it) */
    static const struct { const char *name; Result (*fn)(void); } svc[] = {
        {"set", setInitialize},         {"account", acc_init},       {"ns", nsInitialize},
        {"pm:dmnt", pmdmntInitialize},  {"pm:info", pminfoInitialize}, {"pm:shell", pmshellInitialize},
        {"hid", hidInitialize},         {"hid:sys", hidsysInitialize}, {"pl", pl_init},
        {"socket", sock_init},
    };
    for (unsigned i = 0; i < sizeof svc / sizeof svc[0]; i++) {
        rc = retry(svc[i].fn);
        if (R_FAILED(rc)) diagAbortWithResult(rc);
    }
    if (R_SUCCEEDED(nifmInitialize(NifmServiceType_User))) { /* optional: keeps the network request machinery alive */ }
}

void __appExit(void) {
    nifmExit();
    socketExit();
    plExit();
    hidsysExit();
    hidExit();
    pmshellExit();
    pminfoExit();
    pmdmntExit();
    nsExit();
    accountExit();
    setExit();
    fsdevUnmountAll();
    fsExit();
    smExit();
}

#define BATT_EVERY_MS (10ULL * 60 * 1000)
#define HALF_AWAKE_EVERY_MS (2ULL * 60 * 1000)

/* Battery power in mW from the MAX17050 fuel gauge (AvgCurrent x AvgVCELL, the registers Status
 * Monitor reads; negative = discharging). The session is opened per read so nothing is held
 * across sleep. 0 = unavailable. */
static int g_i2c;
static int gauge_reg(I2cSession *s, u8 reg, u16 *out) {
    if (R_FAILED(i2csessionSendAuto(s, &reg, 1, I2cTransactionOption_All))) return 0;
    return R_SUCCEEDED(i2csessionReceiveAuto(s, out, 2, I2cTransactionOption_All));
}
static int battery_mw(double *mw) {
    if (!g_i2c) return 0;
    I2cSession s;
    if (R_FAILED(i2cOpenSession(&s, I2cDevice_Max17050))) return 0;
    u16 cur = 0, volt = 0;
    int ok = gauge_reg(&s, 0x0B, &cur) && gauge_reg(&s, 0x19, &volt);
    i2csessionClose(&s);
    if (ok) *mw = ((s16)cur * 1.5625 / 5.0) * (volt * 0.078125 / 1000.0); /* 5 mOhm sense resistor */
    return ok;
}

/* "battery: 64% (raw 63.82%), -1234 mW, charger 0, <why>": the drain rate for sleep analysis */
static void log_battery(int psm, const char *why) {
    if (!psm) return;
    u32 pct = 0;
    double raw = 0, mw = 0;
    PsmChargerType ch = PsmChargerType_Unconnected;
    psmGetBatteryChargePercentage(&pct);
    psmGetRawBatteryChargePercentage(&raw);
    psmGetChargerType(&ch);
    char p[24] = "";
    if (battery_mw(&mw)) snprintf(p, sizeof p, ", %.0f mW", mw);
    char m[128];
    snprintf(m, sizeof m, "battery: %u%% (raw %.2f%%)%s, charger %d, %s", (unsigned)pct, raw, p, (int)ch, why);
    ssh_log(1, m);
}

/* Half-awake (screen off, console not asleep): normally ~15 s before real sleep, but it has run for
 * 38-157 min with the battery draining ~9%/h. Every 2 min while it lasts, log what might hold it:
 * power draw, network state, per-core CPU load and processes that did not exist when the screen
 * went off. */
#define MAX_PROCS 96
static u64 g_base[MAX_PROCS];
static s32 g_nbase;

static s32 list_procs(u64 *pids) {
    s32 n = 0;
    if (R_FAILED(svcGetProcessList(&n, pids, MAX_PROCS))) return -1;
    return n;
}

/* Per-core CPU load: the kernel reports a core's idle time only to a thread running on that core
 * (the Status Monitor method), so one short thread per core reads it. Cores 0-2 run the
 * application, core 3 the system and sysmodules. Load = busy share since the previous snapshot. */
static u64 g_idle[4], g_idle_tick;
static int g_idle_ok;

static void idle_fn(void *arg) {
    u64 *out = arg;
    if (R_FAILED(svcGetInfo(out, InfoType_IdleTickCount, INVALID_HANDLE, (u64)-1))) *out = ~0ULL;
}

static int read_idle(u64 out[4]) {
    Thread t[4];
    int made[4] = {0};
    int ok = 1;
    for (int c = 0; c < 4; c++) {
        out[c] = ~0ULL;
        /* above the main thread so a busy core still runs it */
        made[c] = R_SUCCEEDED(threadCreate(&t[c], idle_fn, &out[c], NULL, 0x1000, 0x1C, c)) && R_SUCCEEDED(threadStart(&t[c]));
    }
    for (int c = 0; c < 4; c++) {
        if (made[c]) threadWaitForExit(&t[c]);
        threadClose(&t[c]);
        if (!made[c] || out[c] == ~0ULL) ok = 0;
    }
    return ok;
}

static void cpu_snapshot(void) {
    g_idle_ok = read_idle(g_idle);
    g_idle_tick = armGetSystemTick();
}

/* " cpu 3/2/1/40%" (cores 0/1/2/3) since the previous snapshot, then takes a new one */
static int cpu_load(char *buf, size_t len) {
    u64 now[4], tick = armGetSystemTick();
    int now_ok = read_idle(now);
    int ok = now_ok && g_idle_ok && tick > g_idle_tick;
    int k = 0;
    if (ok) {
        k += snprintf(buf, len, ", cpu");
        for (int c = 0; c < 4; c++) {
            u64 idle = now[c] - g_idle[c];
            u64 span = tick - g_idle_tick;
            int busy = idle >= span ? 0 : (int)(100 - idle * 100 / span);
            k += snprintf(buf + k, len - k, "%s%d", c ? "/" : " ", busy);
        }
        k += snprintf(buf + k, len - k, "%%");
    } else {
        k += snprintf(buf, len, ", cpu n/a");
    }
    memcpy(g_idle, now, sizeof g_idle);
    g_idle_ok = now_ok;
    g_idle_tick = tick;
    return k;
}

static void half_awake_begin(void) { g_nbase = list_procs(g_base); }

static void half_awake_log(int psm, u64 since_ms) {
    char why[48];
    snprintf(why, sizeof why, "half-awake %llu min", (unsigned long long)((ssh_monotonic_ms() - since_ms) / 60000));
    log_battery(psm, why);

    char m[256];
    int k = 0;
    NifmInternetConnectionType type = 0;
    u32 strength = 0;
    NifmInternetConnectionStatus st = 0;
    bool wifi = false;
    nifmIsWirelessCommunicationEnabled(&wifi);
    if (R_SUCCEEDED(nifmGetInternetConnectionStatus(&type, &strength, &st)))
        k += snprintf(m + k, sizeof m - k, "half-awake: radio %d, net type %d status %d strength %u", wifi, (int)type, (int)st, (unsigned)strength);
    else
        k += snprintf(m + k, sizeof m - k, "half-awake: radio %d, net down", wifi);
    k += cpu_load(m + k, sizeof m - k);

    u64 app = 0, pids[MAX_PROCS];
    if (R_SUCCEEDED(pmdmntGetApplicationProcessId(&app))) {
        u64 tid = 0;
        pmdmntGetProgramId(&tid, app);
        k += snprintf(m + k, sizeof m - k, ", app %016llx", (unsigned long long)tid);
    } else {
        k += snprintf(m + k, sizeof m - k, ", no app");
    }
    s32 n = list_procs(pids);
    if (n >= 0) {
        k += snprintf(m + k, sizeof m - k, ", %d procs; new:", (int)n);
        int any = 0;
        for (s32 i = 0; i < n && k < (int)sizeof m - 20; i++) {
            int old = 0;
            for (s32 j = 0; j < g_nbase && !old; j++) old = g_base[j] == pids[i];
            if (old) continue;
            u64 tid = 0;
            pmdmntGetProgramId(&tid, pids[i]);
            k += snprintf(m + k, sizeof m - k, " %016llx", (unsigned long long)tid);
            any = 1;
        }
        if (!any) k += snprintf(m + k, sizeof m - k, " none");
    }
    ssh_log(1, m);
}

static void resync_clock(void) {
    if (R_SUCCEEDED(timeInitialize())) {
        __libnx_init_time();
        timeExit();
    }
}

int main(void) {
    app_init();
    AppLoop loop = {0, 0, 0};
    int psc = pwr_init(); /* sleep recorder */
    int psm = R_SUCCEEDED(psmInitialize());
    g_i2c = R_SUCCEEDED(i2cInitialize());
    u64 gap_ms = 0, next_batt = 0, half_since = 0, next_half = 0;
    int need_base = 1;
    cpu_snapshot();
    for (;;) {
        /* leaving full awake (screen off) or asleep: no SD card, no network, nothing */
        if (pwr_awake()) app_step(&loop);
        if (pwr_can_log()) {
            int ev = pwr_drain();
            if (ev & PWR_SCREEN_OFF) log_battery(psm, "screen off");
            if (pwr_awake()) {
                half_since = 0;
                need_base = 1;
            } else if (!half_since) { /* screen off, or a wake from sleep that kept the screen off */
                half_since = ssh_monotonic_ms();
                next_half = half_since + HALF_AWAKE_EVERY_MS;
                if (need_base) half_awake_begin(); /* processes as of the screen going off */
                cpu_snapshot();
                need_base = 0;
            } else if (ssh_monotonic_ms() >= next_half) {
                half_awake_log(psm, half_since);
                next_half = ssh_monotonic_ms() + HALF_AWAKE_EVERY_MS;
            }
            if (ev & PWR_AWAKE) {
                resync_clock(); /* log time = boot clock + ticks: correct it in case the tick stopped in sleep */
                log_battery(psm, (ev & PWR_WOKE) ? "woke from sleep" : "screen on (never slept)");
                next_batt = ssh_monotonic_ms() + BATT_EVERY_MS;
                cpu_snapshot(); /* the 10-min window starts now, not before the sleep */
            }
            if (ev & PWR_WOKE) sync_on_wake();
            if (pwr_awake() && ssh_monotonic_ms() >= next_batt) {
                log_battery(psm, "awake");
                char c[48], m[96];
                cpu_load(c, sizeof c);
                snprintf(m, sizeof m, "awake: since the last battery line%s", c);
                ssh_log(1, m);
                next_batt = ssh_monotonic_ms() + BATT_EVERY_MS;
            }
            if (gap_ms) {
                char m[64];
                snprintf(m, sizeof m, "loop: a 100 ms nap took %llu s", (unsigned long long)(gap_ms / 1000));
                ssh_log(1, m);
                if (!psc) sync_on_wake(); /* no psc: a long nap is the only sign of a wake */
                gap_ms = 0;
            }
        }
        /* nothing runs in sleep: a nap of 10 s or more means the console slept (or the tick stopped,
           in which case this never fires; the psc recorder is the reliable signal) */
        u64 m0 = ssh_monotonic_ms();
        sleep_ms(100);
        u64 d = ssh_monotonic_ms() - m0;
        if (d >= 10000) {
            gap_ms = d;
            half_since = 0; /* slept: a following half-awake spell is timed from the wake */
        }
    }
    return 0;
}
