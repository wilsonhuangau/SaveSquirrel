/* libnx stand-in for the host harness. The console is the current directory:
 *   sdmc:/            real directory "sdmc:" (SD card; sysmodule paths work unchanged as relative paths)
 *   svsync:           symlink created by fsdevMountDevice -> the mounted save's directory
 *   world/users.txt   "<32 hex uid> <nickname>" per line;  world/lastuser  uid of the last opened user
 *   world/titles.txt  "<16 hex tid> <name>";               world/nickname  console name
 *   world/saves/<uid>/<tid>/...   save contents;  world/extra/<uid>_<tid>  "save_id commit_id timestamp"
 */
#include "../ht.h"

#include <dirent.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <switch.h>

int ht_fw_major = 18, ht_fw_minor = 1, ht_fw_micro = 0;
static char g_mounted_uid[40], g_mounted_tid[20];

void svcSleepThread(s64 ns) { (void)ns; } /* virtual time: the loop never really sleeps */
int hosversionBefore(int a, int b, int c) {
    return (ht_fw_major << 16 | ht_fw_minor << 8 | ht_fw_micro) < (a << 16 | b << 8 | c);
}

static void rd_line(const char *path, char *buf, size_t n) {
    buf[0] = 0;
    FILE *f = fopen(path, "r");
    if (!f) return;
    if (fgets(buf, (int)n, f)) buf[strcspn(buf, "\r\n")] = 0;
    fclose(f);
}

/* ---- account ---- */
static int hexval(char c) { return c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1; }
static int parse_uid(const char *s, AccountUid *u) {
    unsigned char b[16];
    for (int i = 0; i < 16; i++) {
        int h = hexval(s[2 * i]), l = hexval(s[2 * i + 1]);
        if (h < 0 || l < 0) return -1;
        b[i] = (unsigned char)(h << 4 | l);
    }
    memcpy(u, b, 16);
    return 0;
}

Result accountListAllUsers(AccountUid *uids, s32 max, s32 *total) {
    FILE *f = fopen("world/users.txt", "r");
    s32 n = 0;
    char ln[128];
    while (f && fgets(ln, sizeof ln, f) && n < max) {
        if (strlen(ln) < 33 || parse_uid(ln, &uids[n]) != 0) continue;
        n++;
    }
    if (f) fclose(f);
    *total = n;
    return 0;
}
Result accountGetLastOpenedUser(AccountUid *uid) {
    char b[64];
    rd_line("world/lastuser", b, sizeof b);
    return strlen(b) >= 32 && parse_uid(b, uid) == 0 ? 0 : 0x202;
}
static AccountUid g_prof_uid;
Result accountGetProfile(AccountProfile *p, AccountUid uid) { p->dummy = 1; g_prof_uid = uid; return 0; }
Result accountProfileGet(AccountProfile *p, void *ud, AccountProfileBase *base) {
    (void)p; (void)ud;
    char want[33];
    for (int i = 0; i < 16; i++) snprintf(want + 2 * i, 3, "%02x", ((unsigned char *)&g_prof_uid)[i]);
    FILE *f = fopen("world/users.txt", "r");
    char ln[128];
    while (f && fgets(ln, sizeof ln, f)) {
        if (strncmp(ln, want, 32)) continue;
        ln[strcspn(ln, "\r\n")] = 0;
        snprintf(base->nickname, sizeof base->nickname, "%s", ln + (strlen(ln) > 33 ? 33 : strlen(ln)));
        break;
    }
    if (f) fclose(f);
    return 0;
}
void accountProfileClose(AccountProfile *p) { (void)p; }

/* ---- set ---- */
Result setGetSystemLanguage(u64 *code) { *code = 0; return 0; }
Result setMakeLanguage(u64 code, SetLanguage *out) { (void)code; *out = SetLanguage_ENUS; return 0; }
Result setsysInitialize(void) { return 0; }
void setsysExit(void) {}
Result setsysGetDeviceNickname(SetSysDeviceNickName *out) {
    char b[128];
    rd_line("world/nickname", b, sizeof b);
    if (!b[0]) snprintf(b, sizeof b, "Nintendo Switch");
    snprintf(out->nickname, sizeof out->nickname, "%s", b);
    return 0;
}

/* ---- ns ---- */
Result nsGetApplicationControlData(NsApplicationControlSource src, u64 app_id, NsApplicationControlData *out, size_t size, u64 *actual) {
    (void)src; (void)size;
    FILE *f = fopen("world/titles.txt", "r");
    char ln[256], want[20];
    snprintf(want, sizeof want, "%016llx", (unsigned long long)app_id);
    while (f && fgets(ln, sizeof ln, f)) {
        if (strncmp(ln, want, 16)) continue;
        ln[strcspn(ln, "\r\n")] = 0;
        memset(out, 0, sizeof *out);
        snprintf(out->nacp.lang[0].name, sizeof out->nacp.lang[0].name, "%s", ln + (strlen(ln) > 17 ? 17 : strlen(ln)));
        static const u8 jpg[] = {0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, 'J', 'F', 'I', 'F', 0, 1, 0xFF, 0xD9};
        memcpy(out->icon, jpg, sizeof jpg);
        *actual = sizeof(NacpStruct) + sizeof jpg;
        fclose(f);
        return 0;
    }
    if (f) fclose(f);
    return 0x1234;
}

Result nsListApplicationRecord(NsApplicationRecord *records, s32 count, s32 entry_offset, s32 *out_count) {
    FILE *f = fopen("world/titles.txt", "r");
    char ln[256];
    s32 i = 0, n = 0;
    while (f && fgets(ln, sizeof ln, f) && n < count) {
        if (strlen(ln) < 16) continue;
        if (i++ < entry_offset) continue;
        memset(&records[n], 0, sizeof records[n]);
        records[n++].application_id = strtoull(ln, NULL, 16);
    }
    if (f) fclose(f);
    *out_count = n;
    return 0;
}

/* ---- pdm: every listed title was played for an hour, twice ---- */
Result pdmqryInitialize(void) { return 0; }
Result pdmqryQueryPlayStatisticsByApplicationIdAndUserAccountId(u64 application_id, AccountUid uid, _Bool flag, PdmPlayStatistics *stats) {
    (void)uid; (void)flag;
    memset(stats, 0, sizeof *stats);
    stats->program_id = application_id;
    stats->playtime = 3600ULL * 1000000000ULL;
    stats->total_launches = 2;
    stats->first_timestamp_user = 1700000000;
    stats->last_timestamp_user = 1700003600;
    return 0;
}

/* ---- fs: saves ---- */
typedef struct { char uid[40], tid[20]; } SaveRef;

static int cmp_ref(const void *a, const void *b) {
    const SaveRef *x = a, *y = b;
    int c = strcmp(x->uid, y->uid);
    return c ? c : strcmp(x->tid, y->tid);
}
static int is_name(const char *n) { return n[0] != '.'; }

static SaveRef *list_saves(int *count) {
    int cap = 16, n = 0;
    SaveRef *v = malloc(sizeof(SaveRef) * (size_t)cap);
    DIR *d = opendir("world/saves");
    struct dirent *de;
    while (d && (de = readdir(d))) {
        if (!is_name(de->d_name)) continue;
        char p[256];
        snprintf(p, sizeof p, "world/saves/%s", de->d_name);
        DIR *d2 = opendir(p);
        struct dirent *e2;
        while (d2 && (e2 = readdir(d2))) {
            if (!is_name(e2->d_name)) continue;
            if (n == cap) v = realloc(v, sizeof(SaveRef) * (size_t)(cap *= 2));
            snprintf(v[n].uid, sizeof v[n].uid, "%s", de->d_name);
            snprintf(v[n].tid, sizeof v[n].tid, "%s", e2->d_name);
            n++;
        }
        if (d2) closedir(d2);
    }
    if (d) closedir(d);
    qsort(v, (size_t)n, sizeof *v, cmp_ref);
    *count = n;
    return v;
}

static u64 fnv(const char *a, const char *b) {
    u64 h = 1469598103934665603ULL;
    for (const char *s = a; *s; s++) h = (h ^ (unsigned char)*s) * 1099511628211ULL;
    for (const char *s = b; *s; s++) h = (h ^ (unsigned char)*s) * 1099511628211ULL;
    return h;
}

static int read_extra(const char *uid, const char *tid, u64 *save_id, u64 *commit, u64 *ts) {
    char p[160];
    snprintf(p, sizeof p, "world/extra/%s_%s", uid, tid);
    FILE *f = fopen(p, "r");
    if (!f) return -1;
    unsigned long long a = 0, b = 0, c = 0;
    int ok = fscanf(f, "%llu %llu %llu", &a, &b, &c) == 3;
    fclose(f);
    *save_id = a; *commit = b; *ts = c;
    return ok ? 0 : -1;
}
static void write_extra(const char *uid, const char *tid, u64 save_id, u64 commit, u64 ts) {
    char p[160];
    mkdir("world/extra", 0755);
    snprintf(p, sizeof p, "world/extra/%s_%s", uid, tid);
    FILE *f = fopen(p, "w");
    if (!f) return;
    fprintf(f, "%llu %llu %llu\n", (unsigned long long)save_id, (unsigned long long)commit, (unsigned long long)ts);
    fclose(f);
}

Result fsOpenSaveDataInfoReader(FsSaveDataInfoReader *r, FsSaveDataSpaceId space) {
    (void)space;
    r->idx = 0;
    r->list = list_saves(&r->n);
    return 0;
}
Result fsSaveDataInfoReaderRead(FsSaveDataInfoReader *r, FsSaveDataInfo *out, s64 max, s64 *total) {
    SaveRef *v = r->list;
    s64 k = 0;
    while (k < max && r->idx < r->n) {
        SaveRef *s = &v[r->idx++];
        memset(&out[k], 0, sizeof out[k]);
        parse_uid(s->uid, &out[k].uid);
        out[k].application_id = strtoull(s->tid, NULL, 16);
        out[k].save_data_type = FsSaveDataType_Account;
        out[k].save_data_id = fnv(s->uid, s->tid);
        k++;
    }
    *total = k;
    return 0;
}
void fsSaveDataInfoReaderClose(FsSaveDataInfoReader *r) { free(r->list); r->list = NULL; }

Result fsReadSaveDataFileSystemExtraDataBySaveDataSpaceId(void *buf, size_t size, FsSaveDataSpaceId space, u64 save_id) {
    (void)space; (void)size;
    int n;
    SaveRef *v = list_saves(&n);
    Result rc = 0x2e02;
    for (int i = 0; i < n; i++) {
        if (fnv(v[i].uid, v[i].tid) != save_id) continue;
        u64 sid, cid, ts;
        if (read_extra(v[i].uid, v[i].tid, &sid, &cid, &ts) != 0) break; /* no extra data: has_extra = 0 */
        FsSaveDataExtraData *x = buf;
        memset(x, 0, sizeof *x);
        x->commit_id = cid;
        x->timestamp = ts;
        x->data_size = 0x800000;
        x->journal_size = 0x400000;
        x->owner_id = strtoull(v[i].tid, NULL, 16);
        rc = 0;
        break;
    }
    free(v);
    return rc;
}

Result fsOpenSaveDataFileSystem(FsFileSystem *fs, FsSaveDataSpaceId space, const FsSaveDataAttribute *attr) {
    (void)space;
    char uid[40];
    for (int i = 0; i < 16; i++) snprintf(uid + 2 * i, 3, "%02x", ((const unsigned char *)&attr->uid)[i]);
    char tid[20];
    snprintf(tid, sizeof tid, "%016llx", (unsigned long long)attr->application_id);
    char cwd[400];
    if (!getcwd(cwd, sizeof cwd)) return 1;
    snprintf(fs->dir, sizeof fs->dir, "%s/world/saves/%s/%s", cwd, uid, tid);
    struct stat st;
    if (stat(fs->dir, &st) != 0) return 0x2e02;
    snprintf(g_mounted_uid, sizeof g_mounted_uid, "%s", uid);
    snprintf(g_mounted_tid, sizeof g_mounted_tid, "%s", tid);
    return 0;
}
void fsFsClose(FsFileSystem *fs) { (void)fs; }

int fsdevMountDevice(const char *name, FsFileSystem fs) {
    char link[64];
    snprintf(link, sizeof link, "%s:", name);
    if (symlink(fs.dir, link) != 0) return -1; /* already mounted -> error like the real one */
    return 0;
}
int fsdevUnmountDevice(const char *name) {
    char link[64];
    snprintf(link, sizeof link, "%s:", name);
    g_mounted_uid[0] = 0;
    return unlink(link) == 0 ? 0 : -1;
}
Result fsdevCommitDevice(const char *name) {
    (void)name;
    return g_mounted_uid[0] && ht_world_commit(g_mounted_uid, g_mounted_tid) == 0 ? 0 : 1;
}

/* ---- world editing (harness side) ---- */
void ht_world_init(void) {
    mkdir("sdmc:", 0755);
    mkdir("world", 0755);
    mkdir("world/saves", 0755);
    mkdir("world/extra", 0755);
}

int ht_world_commit(const char *uid, const char *tid) {
    u64 sid, cid, ts;
    if (read_extra(uid, tid, &sid, &cid, &ts) != 0) { sid = fnv(uid, tid); cid = 0; }
    write_extra(uid, tid, sid, cid + 1, (u64)time(NULL));
    return 0;
}

static int mkdirs(char *p) {
    for (char *s = p + 1; *s; s++) {
        if (*s != '/') continue;
        *s = 0;
        mkdir(p, 0755);
        *s = '/';
    }
    return 0;
}

int ht_world_write(const char *uid, const char *tid, const char *path, long size, unsigned seed) {
    char p[400];
    snprintf(p, sizeof p, "world/saves/%s/%s/%s", uid, tid, path);
    mkdirs(p);
    FILE *f = fopen(p, "wb");
    if (!f) return -1;
    unsigned long long x = seed * 2654435761ULL + 88172645463325252ULL;
    unsigned char blk[4096];
    for (long off = 0, b = 0; off < size; off += (long)sizeof blk, b++) {
        for (size_t i = 0; i < sizeof blk; i++) {
            if (b & 1) { /* incompressible */
                x ^= x << 13; x ^= x >> 7; x ^= x << 17;
                blk[i] = (unsigned char)x;
            } else { /* compressible, seed dependent */
                blk[i] = (unsigned char)('a' + (i / 16 + seed) % 23);
            }
        }
        long n = size - off < (long)sizeof blk ? size - off : (long)sizeof blk;
        fwrite(blk, 1, (size_t)n, f);
    }
    fclose(f);
    u64 sid, cid, ts;
    if (read_extra(uid, tid, &sid, &cid, &ts) != 0) write_extra(uid, tid, fnv(uid, tid), 1, (u64)time(NULL));
    return 0;
}

int ht_world_rm(const char *uid, const char *tid, const char *path) {
    char p[400];
    snprintf(p, sizeof p, "world/saves/%s/%s/%s", uid, tid, path);
    return remove(p);
}
