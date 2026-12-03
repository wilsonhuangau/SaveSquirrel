/* SaveSquirrel sysmodule event loop (DESIGN section 6): application pid poll, 1 s cmd poll, idle. */
#include "app.h"

#include <stdio.h>
#include <string.h>

#include "host.h"
#include "play.h"
#include "proc.h"
#include "saves.h"
#include "sync.h"

void app_init(void) {
    saves_init();
    sync_init();
    play_init(R_SUCCEEDED(pdmqryInitialize()));
    {
        SetSysDeviceNickName nn;
        if (R_SUCCEEDED(setsysInitialize())) {
            memset(&nn, 0, sizeof nn);
            if (R_SUCCEEDED(setsysGetDeviceNickname(&nn))) sync_set_device_default(nn.nickname);
            setsysExit();
        }
    }
}

void app_step(AppLoop *l) {
    u64 pid = 0, tid = 0;
    int running = proc_app(&pid, &tid);

    if (running && pid != l->cur_pid) {
        if (l->cur_pid) { ssh_log(2, "application replaced without an observed exit"); play_on_exit(); }
        l->cur_pid = pid;
        l->cur_tid = tid;
        char s[64];
        snprintf(s, sizeof s, "application %016llx started (pid %llu)", (unsigned long long)tid, (unsigned long long)pid);
        ssh_log(1, s);
        if (sync_on_launch(tid)) l->cur_pid = 0; /* we closed it ourselves: no exit flow */
        else {
            (void)saves_title_name(tid); /* name + icon for the library */
            play_on_start(tid);
        }
    } else if (!running && l->cur_pid) {
        u64 t = l->cur_tid;
        l->cur_pid = l->cur_tid = 0;
        char s[64];
        snprintf(s, sizeof s, "application %016llx exited", (unsigned long long)t);
        ssh_log(1, s);
        play_on_exit();
        sync_on_exit(t);
    }
    if (running && l->cur_pid) play_step();

    u64 now = ssh_monotonic_ms();
    if (now >= l->next_cmd) {
        l->next_cmd = now + 1000;
        sync_poll_commands();
    }
    if (!running && !proc_app(NULL, NULL)) {
        sync_run_queue();
        sync_idle();
    }
}
