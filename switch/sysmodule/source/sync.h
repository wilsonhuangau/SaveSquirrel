/* Sync flows: launch / exit / idle / overlay commands (DESIGN sections 4 and 6). */
#ifndef SS_SYNC_H
#define SS_SYNC_H

#include <switch.h>

#define SS_DIR "sdmc:/config/SaveSquirrel"

int sync_init(void);                 /* opens the core (retried by sync_idle if it fails) */
void sync_set_device_default(const char *nick); /* console name, sent to the core as device_default */
int sync_on_launch(u64 tid);         /* returns 1 if it terminated the game (suppress the exit flow) */
void sync_on_exit(u64 tid);
void sync_idle(void);                /* only call with no application running */
void sync_on_wake(void);             /* the console just woke from sleep: idle pass soon (retried while offline) */
void sync_poll_commands(void);       /* reads the cmd dir; queues followups */
void sync_run_queue(void);           /* only call with no application running */

struct SsCore;
struct SsCore *sync_core(void);       /* the core handle (NULL until opened) */

#endif
