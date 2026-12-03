/* Play time tracking (DESIGN 9.5). */
#ifndef SS_PLAY_H
#define SS_PLAY_H

#include <stddef.h>
#include <switch.h>

void play_init(int pdm_ok);       /* pdm_ok: pdm:qry is available */
void play_on_start(u64 tid);      /* the application started (after the launch flow kept it running) */
void play_step(void);             /* every loop iteration while an application runs */
void play_on_exit(void);          /* the application exited */
void play_totals_idle(void);      /* idle: console statistics, at most hourly */
void play_save_icon(u64 app_id, const u8 *jpeg, size_t len); /* icons/<id>.jpg once */

#endif
