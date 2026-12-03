/* The sysmodule's event loop, split out of main.c so the host test harness can drive it (hosttest/). */
#ifndef SS_APP_H
#define SS_APP_H

#include <switch.h>

typedef struct {
    u64 cur_pid, cur_tid; /* application being tracked */
    u64 next_cmd;         /* ssh_monotonic_ms() deadline of the next cmd/ poll */
} AppLoop;

void app_init(void);           /* saves/sync init + console nickname -> core */
void app_step(AppLoop *l);     /* one loop iteration (everything except the 100 ms sleep) */

#endif
