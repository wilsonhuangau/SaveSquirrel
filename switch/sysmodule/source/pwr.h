/* Sleep recorder: a psc:m power-state module on its own thread (acknowledges every request at
 * once, so it never holds up sleep) that records each state change for the log, pauses the main
 * loop while the console is not fully awake and reports real wakes. Switch only (not in hosttest). */
#ifndef SS_PWR_H
#define SS_PWR_H

#include <switch.h>

int pwr_init(void);   /* 1 = registered with psc (else the main loop falls back to nap-gap detection) */
int pwr_awake(void);  /* 1 only in full awake: otherwise the main loop does nothing at all */
int pwr_can_log(void); /* awake or screen-off-but-not-sleeping: the SD card is safe to write */
/* Writes recorded transitions to the log (only call while pwr_can_log()); returns PWR_* flags. */
#define PWR_SCREEN_OFF 1 /* left full awake (screen off) */
#define PWR_AWAKE 2      /* back in full awake */
#define PWR_WOKE 4       /* ... after real sleep (ReadySleep or deeper) */
int pwr_drain(void);

#endif
