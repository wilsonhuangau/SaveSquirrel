/* Host-test stand-in for <switch.h>: only the libnx types/functions the SaveSquirrel sysmodule sources use.
 * The "console" is a sandbox directory (see nxstub.c). Not a libnx re-implementation. */
#ifndef HT_NXSTUB_SWITCH_H
#define HT_NXSTUB_SWITCH_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef int32_t s32;
typedef int64_t s64;
typedef u32 Result;

#define R_SUCCEEDED(rc) ((rc) == 0)
#define R_FAILED(rc) ((rc) != 0)
#define MAKERESULT(module, desc) ((((module)&0x1FF)) | ((desc)&0x1FFF) << 9)

/* ---- svc / hos ---- */
void svcSleepThread(s64 ns);
int hosversionBefore(int a, int b, int c);

/* ---- account ---- */
#define ACC_USER_LIST_SIZE 8
typedef struct { u64 uid[2]; } AccountUid;
typedef struct { u64 dummy; } AccountProfile;
typedef struct { AccountUid uid; u32 pad; u64 pad2; char nickname[0x20]; u8 unk[0x80]; } AccountProfileBase;
Result accountListAllUsers(AccountUid *uids, s32 max, s32 *total);
Result accountGetLastOpenedUser(AccountUid *uid);
Result accountGetProfile(AccountProfile *p, AccountUid uid);
Result accountProfileGet(AccountProfile *p, void *userdata, AccountProfileBase *base);
void accountProfileClose(AccountProfile *p);

/* ---- set / setsys ---- */
typedef enum {
    SetLanguage_JA, SetLanguage_ENUS, SetLanguage_FR, SetLanguage_DE, SetLanguage_IT, SetLanguage_ES, SetLanguage_ZHCN,
    SetLanguage_KO, SetLanguage_NL, SetLanguage_PT, SetLanguage_RU, SetLanguage_ZHTW, SetLanguage_ENGB, SetLanguage_FRCA,
    SetLanguage_ES419, SetLanguage_ZHHANS, SetLanguage_ZHHANT, SetLanguage_PTBR
} SetLanguage;
typedef struct { char nickname[0x80]; } SetSysDeviceNickName;
Result setGetSystemLanguage(u64 *code);
Result setMakeLanguage(u64 code, SetLanguage *out);
Result setsysInitialize(void);
void setsysExit(void);
Result setsysGetDeviceNickname(SetSysDeviceNickName *out);

/* ---- ns ---- */
typedef struct { char name[0x200]; char author[0x100]; } NacpLanguageEntry;
typedef struct { NacpLanguageEntry lang[16]; u8 rest[0x3000 - 16 * 0x300]; } NacpStruct;
typedef struct { NacpStruct nacp; u8 icon[0x20000]; } NsApplicationControlData;
typedef enum { NsApplicationControlSource_Storage = 1 } NsApplicationControlSource;
Result nsGetApplicationControlData(NsApplicationControlSource src, u64 app_id, NsApplicationControlData *out, size_t size, u64 *actual);
typedef struct { u64 application_id; u8 type; u8 unk_x09; u8 unk_x0a[6]; u8 unk_x10; u8 unk_x11[7]; } NsApplicationRecord;
Result nsListApplicationRecord(NsApplicationRecord *records, s32 count, s32 entry_offset, s32 *out_count);

/* ---- pdm ---- */
typedef struct {
    u64 program_id; u32 first_entry_index; u32 pad; u64 first_timestamp_user; u64 first_timestamp_network;
    u32 last_entry_index; u32 pad2; u64 last_timestamp_user; u64 last_timestamp_network;
    u64 playtime; u32 total_launches; u32 pad3;
} PdmPlayStatistics;
Result pdmqryInitialize(void);
Result pdmqryQueryPlayStatisticsByApplicationIdAndUserAccountId(u64 application_id, AccountUid uid, _Bool flag, PdmPlayStatistics *stats);

/* ---- fs ---- */
typedef enum { FsSaveDataType_Account = 1 } FsSaveDataType;
typedef enum { FsSaveDataSpaceId_User = 1 } FsSaveDataSpaceId;
typedef struct {
    u64 application_id;
    AccountUid uid;
    u64 system_save_data_id;
    u8 save_data_type;
    u8 save_data_rank;
    u16 save_data_index;
} FsSaveDataAttribute;
typedef struct {
    u64 save_data_id;
    u8 save_data_space_id;
    u8 save_data_type;
    AccountUid uid;
    u64 application_id;
    u8 save_data_rank;
    u16 save_data_index;
} FsSaveDataInfo;
typedef struct {
    FsSaveDataAttribute attr;
    u64 owner_id;
    u64 timestamp;
    u32 flags;
    s64 data_size;
    s64 journal_size;
    u64 commit_id;
} FsSaveDataExtraData;
typedef struct { int idx; int n; void *list; } FsSaveDataInfoReader;
typedef struct { char dir[512]; } FsFileSystem;
Result fsOpenSaveDataInfoReader(FsSaveDataInfoReader *r, FsSaveDataSpaceId space);
Result fsSaveDataInfoReaderRead(FsSaveDataInfoReader *r, FsSaveDataInfo *out, s64 max, s64 *total);
void fsSaveDataInfoReaderClose(FsSaveDataInfoReader *r);
Result fsReadSaveDataFileSystemExtraDataBySaveDataSpaceId(void *buf, size_t size, FsSaveDataSpaceId space, u64 save_id);
Result fsOpenSaveDataFileSystem(FsFileSystem *fs, FsSaveDataSpaceId space, const FsSaveDataAttribute *attr);
void fsFsClose(FsFileSystem *fs);
int fsdevMountDevice(const char *name, FsFileSystem fs);
int fsdevUnmountDevice(const char *name);
Result fsdevCommitDevice(const char *name);

#endif
