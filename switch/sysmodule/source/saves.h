/* Account saves: enumeration, extra data / JKSV meta, names, mount, save_json. */
#ifndef SS_SAVES_H
#define SS_SAVES_H

#include <switch.h>

#define SS_MOUNT "svsync"
#define SS_ROOT "svsync:/"
#define SS_META_SIZE 86

typedef struct {
    AccountUid auid;
    char uid[33];       /* lowercase hex of the 16 raw bytes (memory order) */
    char nickname[0x21];
    u64 app_id;
    char title[17];     /* 16 lowercase hex */
    u64 save_id;
    u16 index;
    u8 rank;
    u64 commit_id;
    u64 timestamp;
    int has_extra;
    u8 meta[SS_META_SIZE]; /* JKSV SaveMetaData built from the extra data (DESIGN section 2) */
} SaveEntry;

typedef struct {
    SaveEntry *v;
    int n;
} SaveList;

typedef struct {
    AccountUid auid;
    char uid[33];
    char nickname[0x21];
} User;

int saves_init(void);                  /* loads users + console language */
int saves_reload_users(void);          /* returns 1 if the user list changed */
const User *saves_users(int *n);
const User *saves_find_user(const char *uid_hex);
int saves_enumerate(SaveList *out);    /* 0 ok; fills extra data/meta/nicknames */
void saves_free(SaveList *l);
const SaveEntry *saves_find(const SaveList *l, const char *uid, const char *title);
const char *saves_title_name(u64 app_id); /* cached; "" if unknown */

/* Mount as svsync:/ . Refuses (returns non-zero) while an application is running. */
int saves_mount(const SaveEntry *e);
void saves_unmount(void);
int saves_commit(void *ctx); /* ss_commit_cb */

/* Heap strings (free()). extra = raw JSON members without leading comma, or NULL. */
char *saves_json(const SaveEntry *e, int with_root, const char *extra);
char *saves_users_json(void);
char *b64_encode(const u8 *data, size_t n);

#endif
