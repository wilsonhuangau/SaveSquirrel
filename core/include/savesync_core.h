/* SaveSquirrel core C ABI. Every function returning char* returns a heap JSON string that must be
 * released with ss_free(). The core reaches files/sockets/clock only through host/host.h.
 *
 * save_json (check_launch / check_exit / apply_update / upload):
 *   {"uid":"<32 hex = AccountUid bytes>","title":"<16 lowercase hex>","title_name":"...",
 *    "nickname":"...","root":"<mounted save path, e.g. svsync:/>",
 *    "root" may be omitted for ss_check_launch/ss_check_exit: the scan cache (ss_scan) is used and
 *    nothing is mounted/hashed; never scanned -> {"action":"none","reason":"not scanned"}.
 *    "rev":N            (apply_update only: restore this revision instead of the head),
 *    "meta_b64":"..."   (apply_update only: current save's 86 meta bytes, used for the backup zip)}
 *
 * Decision JSON (check_launch / check_exit):
 *   {"action":"none|update|upload|conflict|locked|blocked|offline|error", "auto":bool, "reason":"...",
 *    "adopted":bool, "first_contact":bool, "local_changed":bool, "remote_changed":bool,
 *    "uid","title","title_name","error":"",
 *    "remote":{"rev","device","saved_at","content"}|null,
 *    "prompt": null | {"title":"...","body":"...(may contain \n)","default":"<button id>","timeout_s":30,
 *                      "buttons":[{"id":"...","label":"..."}]}}
 *   "auto":true means the policy is `always`: do it without showing the prompt.
 *   Button ids and what the shell does for each:
 *     update         -> ss_apply_update(), then relaunch the game if result.relaunch
 *     keep_local     -> ss_command("keep_local <uid> <title>")
 *     upload         -> ss_upload(force=0)
 *     force_upload   -> ss_upload(force=1)
 *     always_upload  -> ss_set_policy(.., up="always"), then ss_upload(force=0)
 *     skip           -> nothing (the save stays "pending_upload", asked again next exit)
 *     ok             -> nothing
 *   Timeout/dismiss: use the prompt's "default" button.
 */
#ifndef SAVESYNC_CORE_H
#define SAVESYNC_CORE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SsCore SsCore; /* opaque */

/* Commit hook: called after every extracted file and after clearing the save; return non-zero
 * if the commit succeeded (fsdevCommitDevice). Returning 0 aborts and restores the backup. */
typedef int (*ss_commit_cb)(void *ctx);

SsCore *ss_open(const char *work_dir, const char *config_path); /* NULL on failure */
void ss_close(SsCore *h);
void ss_free(char *s);

/* users_json: [{"uid":"...","nickname":"..."}] -> {"ok":true,"profiles":N} */
char *ss_register(SsCore *h, const char *users_json);
/* -> {"ok":true,"online":true,"heads":N} or {"ok":false,"result":"offline","error":"..."} */
char *ss_refresh(SsCore *h);
char *ss_check_launch(SsCore *h, const char *save_json); /* decision JSON */
char *ss_check_exit(SsCore *h, const char *save_json);   /* decision JSON */
/* -> {"ok":true,"result":"updated","rev":N,"relaunch":bool}
 *  | {"ok":false,"result":"restored|blocked|locked|offline|error","error":"..."} */
char *ss_apply_update(SsCore *h, const char *save_json, ss_commit_cb commit, void *ctx);
/* meta_b64: base64 of the 86 JKSV meta bytes (NULL/"" = synthesize from uid/title).
 * -> {"ok":true,"result":"uploaded|unchanged","rev":N}
 *  | {"ok":false,"result":"conflict|locked|blocked|offline|error","error":"..."} */
char *ss_upload(SsCore *h, const char *save_json, const char *meta_b64, int force);
/* Scan cache (DESIGN section 6): hash a mounted save while no game uses it and remember the
 * result with the save's FsSaveDataExtraData commit_id. save_json needs "root".
 * -> {"ok":true,"content":"<hash>","changed_since_last_sync":bool,"status":"..."} */
char *ss_scan(SsCore *h, const char *save_json, uint64_t commit_id);
/* 1 if the save was never scanned or commit_id differs from the cached one (mount + ss_scan it). */
int ss_needs_scan(SsCore *h, const char *uid, const char *title, uint64_t commit_id);
/* Idle: download newer heads into work/cache. -> {"ok":bool,"fetched":N,"errors":N} */
char *ss_prefetch(SsCore *h);
/* down/up: "ask" | "always" | "never". Returns 1 on success. */
int ss_set_policy(SsCore *h, const char *uid, const char *title, const char *down, const char *up);
/* Overlay commands: sync | pause | resume | history u t | restore u t rev | rollback u t rev |
 * keep_local u t | use_server u t | download u t | upload u t | upload_force u t |
 * policy u t down up | lease u t | unlease u t.
 * Setup commands (work in unconfigured mode; config.ini is written only by the core, atomically,
 * and applied immediately):
 *   pair <server_url> <code>   POST /api/v2/pair {code, device}; on success stores server+token(+device),
 *                              registers known users and refreshes. Result in status "pair".
 *   config <key> <value>       enabled 0|1 | relaunch 0|1 | idle_interval 60-86400 | device <name>
 *                              (1-32 chars, no control chars or '/') | server http://host:port
 *                              (changing the server clears the token). value may contain spaces.
 *   device_default <name>      console's own name, used while `device` is unset (default "switch").
 *   test                       ping; result + latency in status "test".
 *   unpair                     clear the token (keeps server/device) -> unconfigured.
 * Unconfigured (no server or no token): ss_open still succeeds; ss_check_launch/exit return
 * {"action":"none","reason":"not configured"}; ss_refresh/ss_register return
 * {"ok":false,"result":"unconfigured"}; prefetch is a no-op.
 * Commands that need the save mounted return {"ok":true,"followup":{"op":"apply_update"|"upload",
 * "uid","title","rev"?,"force"?}}: mount the save and call ss_apply_update / ss_upload. */
char *ss_command(SsCore *h, const char *line);
/* The console's lifetime play statistics (pdm) as a JSON array
 * [{"uid","title","playtime_s","launches","first","last"}]; uploaded only when it changed. */
char *ss_play_totals(SsCore *h, const char *totals_json);
/* Play sessions (DESIGN 9.5) go through ss_command: "play_begin <uid|-> <title> <start>",
 * "play_uid <uid>", "play_tick <secs> <now>", "play_end <now>", "play_sync". */
/* Also written to work/status.json after every operation. */
char *ss_status(SsCore *h);

#ifdef __cplusplus
}
#endif

/* Files the overlay reads (work dir, written atomically; "updated" = unix ms, strictly increasing
 * per write, use it instead of the FAT mtime to detect fresh data).
 *
 * status.json:
 *   {"version","updated","time"(s),"configured":bool,
 *    "config":{"server","device","enabled","relaunch","idle_interval","token_set":bool} (never the token),
 *    "pair":{"state":"idle|working|ok|error","error","at"(s)},
 *    "test":{"state":"idle|ok|error","error","at"(s),"latency_ms"},
 *    "auth_error":bool (true after any 401, e.g. revoked token -> re-pair; cleared by the next success, pair or unpair),"online","paused","enabled","server","device","last_refresh"(s),
 *    "last_error","users":[{"uid","profile","name"}],
 *    "saves":[{"uid","title","title_name","nickname","profile",
 *              "status":"synced|pending_upload|update_available|conflict|locked|error|blocked|cloud_only",
 *              "base_rev","remote_rev","remote_device","remote_saved_at"(s),"last_sync"(s),"scan_at"(s),
 *              "error","policy_down","policy_up":"ask|always|never","cached":bool}]}
 *
 * history.json (written by the "history u t" command):
 *   {"updated","uid","title","profile",
 *    "history":[{"rev","zip_sha","content","size","saved_at","uploaded_at","device","uid"}, ...]}
 *   (history entries are the server's, passed through unchanged.)
 */
#endif
