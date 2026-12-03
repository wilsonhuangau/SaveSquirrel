/* Shared between the libnx stub, the fakes and the harness. */
#ifndef HT_H
#define HT_H
#include <stdint.h>

/* world (nxstub.c): the "console" is the current directory; world/ holds users, titles, saves */
extern int ht_fw_major, ht_fw_minor, ht_fw_micro;
void ht_world_init(void);
int ht_world_write(const char *uid, const char *tid, const char *path, long size, unsigned seed);
int ht_world_rm(const char *uid, const char *tid, const char *path);
int ht_world_commit(const char *uid, const char *tid); /* bump commit_id (what a game's fsdevCommitDevice does) */

/* fakes (fakes.c) */
extern uint64_t ht_app_pid, ht_app_tid;
extern int ht_relaunch_ok;
void ht_fake_push_button(const char *id);
int ht_fake_unscripted(void);
int ht_fake_errors(void);
void ht_fake_launch(uint64_t tid);
void ht_fake_quit(void);
void ht_fake_report(void *file);
#endif
