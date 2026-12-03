#include "proc.h"

#include <stdio.h>

#include "host.h"

void sleep_ms(int ms) { svcSleepThread((s64)ms * 1000000LL); }

int proc_app(u64 *pid, u64 *tid) {
    u64 p = 0;
    if (R_FAILED(pmdmntGetApplicationProcessId(&p)) || p == 0) return 0;
    if (pid) *pid = p;
    if (tid) {
        u64 t = 0;
        if (R_FAILED(pminfoGetProgramId(&t, p))) return 0; /* process is going away */
        *tid = t;
    }
    return 1;
}

int proc_terminate(u64 tid) {
    Result rc = pmshellTerminateProgram(tid);
    if (R_FAILED(rc)) {
        char l[96];
        snprintf(l, sizeof l, "pmshellTerminateProgram %016llx failed: %08x", (unsigned long long)tid, rc);
        ssh_log(2, l);
    }
    for (int i = 0; i < 100; i++) { /* 10 s */
        if (!proc_app(NULL, NULL)) return 0;
        sleep_ms(100);
    }
    return -1;
}

int proc_relaunch(u64 tid) {
    u64 pid = 0;
    /* every nsdevLaunch* in libnx is limited to <= 17.0.1 */
    if (!hosversionBefore(18, 0, 0)) {
        ssh_log(1, "relaunch: firmware >= 18.0.0, ns:dev launch unavailable; asking the user to reopen the game");
        return -1;
    }
    ssh_log(1, "relaunch: trying ns:dev launch (firmware <= 17.0.1)");
    Result rc = nsdevInitialize();
    if (R_FAILED(rc)) {
        char l[64];
        snprintf(l, sizeof l, "nsdevInitialize failed: %08x", rc);
        ssh_log(2, l);
        return -1;
    }
    rc = nsdevLaunchApplicationForDevelop(&pid, tid, 0);
    if (R_FAILED(rc)) {
        char l[96];
        snprintf(l, sizeof l, "nsdevLaunchApplicationForDevelop failed: %08x", rc);
        ssh_log(2, l);
        /* fallback: explicit storage ids (BuiltInUser, SdCard, GameCard); patch storage = same */
        static const u8 storages[] = {NcmStorageId_BuiltInUser, NcmStorageId_SdCard, NcmStorageId_GameCard};
        for (unsigned i = 0; i < sizeof storages && R_FAILED(rc); i++)
            rc = nsdevLaunchApplicationWithStorageIdForDevelop(&pid, tid, 0, storages[i], storages[i]);
    }
    nsdevExit();
    return R_SUCCEEDED(rc) ? 0 : -1;
}
