# SaveSquirrel design (v2)

Self-hosted cloud saves for real Switch consoles (Atmosphère), stored on your NAS, shared
between several consoles, and readable/writable by JKSV (and anything that uses JKSV zips,
e.g. emulator users importing/exporting JKSV backups).

Language: **Rust** everywhere it can be. The only non-Rust code is the unavoidable thin
libnx glue on the Switch (C) and the Ultrahand overlay (C++, libtesla is header-only C++).

```
Switch (each console)                                       NAS (Docker)
┌──────────────────────────────────────────┐              ┌───────────────────────────────┐
│ sysmodule  (C shell + Rust core .a)       │  HTTP+token │ savesync-server (Rust, axum)  │
│  - polls for game launch / exit           │ ──────────> │  /api/v2/*   sync API         │
│  - launch: compare, popup "update?"       │             │  /dav/*      JKSV WebDAV view │
│  - exit:   compare, popup "upload?"       │             │  /           web UI           │
│  - idle:   refresh heads, prefetch zips   │             │  /data       volume           │
│  - own popup: vi layer + shared font,     │             └───────────────────────────────┘
│    input blocked while shown              │                     ▲
│ Ultrahand overlay (.ovl, C++)             │                     │ WebDAV (same storage)
│  - status, per-game policy, history,      │                     │
│    restore, sync now                      │              JKSV (any console / user)
└──────────────────────────────────────────┘
```

Repository layout:

```
server/        Rust server (axum + dav-server). Replaces the Go prototype (git history 1ccdeea).
core/          Rust crate `savesync-core`: no_std + alloc, builds for the host (tests, CLI) and for
               aarch64-nintendo-switch-freestanding (staticlib for the sysmodule).
core/host/     host.c: the POSIX "host ABI" the core calls (files, dirs, sockets, clock, log).
               Same C file is used on macOS (tests/CLI) and on the Switch.
cli/           Rust bin `savesync-cli` (std): runs the core on a desktop with folder "saves";
               `selftest` = end-to-end scenarios against a running server.
switch/sysmodule/  C shell: libnx init, save enumeration/mount, pm polling, popup, npdm.
switch/overlay/    Ultrahand/Tesla overlay (C++ libtesla).
tools/         smoke.sh (server e2e), build scripts.
```

## 1. Identity: profiles

Account UIDs are generated per console, so "the same person" has a different UID on every
Switch. Saves are therefore keyed by **profile**, not by UID.

- `profile`: slug `[a-z0-9_-]{1,32}`, with a display `name`.
- Each console registers its users: `(device, uid, nickname)`. The server maps every
  `(device, uid)` to a profile. Default: a profile whose name equals the nickname
  (case-insensitive, trimmed) is reused, otherwise a new profile is created from the
  nickname (slugified; fallback `user-<first 8 hex of uid>`). The web UI can re-map a
  `(device, uid)` to another profile (e.g. "Wilson" on one console and "wil" on another).
- JKSV uploads carry the uploading console's UID (in `.nx_save_meta.bin`) and the nickname
  (file name prefix `"<nickname> - <date>.zip"`). Mapping: a known `(any device, uid)` wins,
  else nickname → profile (same rule as above).
- `title`: application id, 16 lowercase hex in the API.
- `device`: label per console (config), sent as `X-Device`. JKSV uploads use device `jksv`.

v1 syncs **account saves** only (`FsSaveDataType_Account`). Device saves are out of scope.

## 2. Archive format = JKSV zip

Every revision is a zip that JKSV can restore directly:
- the save's files at the zip root (relative paths, `/` separators, directories may be
  explicit entries), deflate or stored, no zip64;
- plus the file `.nx_save_meta.bin` at the root: JKSV `fs::SaveMetaData`, packed, 86 bytes,
  little-endian:

| off | size | field | value written by SaveSquirrel |
|---|---|---|---|
| 0 | 4 | magic | `0x56534B4A` ("JKSV" LE) |
| 4 | 1 | revision | 1 |
| 5 | 8 | applicationID | title id |
| 13 | 16 | accountID (AccountUid) | uid of the uploading console's user |
| 29 | 8 | systemSaveID | 0 |
| 37 | 1 | saveDataType | 1 (Account) |
| 38 | 1 | saveDataRank | from extra data (0) |
| 39 | 2 | saveDataIndex | from extra data |
| 41 | 8 | ownerID | from extra data |
| 49 | 8 | timestamp | from extra data |
| 57 | 4 | flags | from extra data |
| 61 | 8 | saveDataSize | from extra data |
| 69 | 8 | journalSize | from extra data |
| 77 | 8 | commitID | from extra data |
| 85 | 1 | saveDataSpaceID | 1 (User) |

The Switch shell reads `FsSaveDataExtraData` (`fsReadSaveDataFileSystemExtraDataBySaveDataSpaceId`)
and hands the 86 bytes to the core. The server **requires** a valid meta file in every
uploaded zip (that is how JKSV uploads are identified); `saveDataSize`/`journalSize` matter
because JKSV/consoles may need to extend the save on restore.

**Content hash** (used to decide "changed or not"): sha256 over the sorted list of entries,
excluding `.nx_save_meta.bin`: for each directory `"D <path>\n"`, for each file
`"F <path> <size> <sha256hex of bytes>\n"`. Directories implied by file paths count as
directories. Computable identically from a save folder and from a zip. The zip file's own
sha256 (`zip_sha`) is only used for transport integrity and server dedup.

Our writer is deterministic (sorted entries, fixed DOS time 2020-01-01, fixed attributes),
so the same content zips to the same bytes on every console, except for the meta file,
which differs per console (uid, timestamp). Server dedup therefore compares the
**content hash** (the client sends it as `X-Save-Content`; the server recomputes it for
JKSV uploads), not `zip_sha`.

## 3. Server

Rust: `axum` + `tokio`, WebDAV via `dav-server` with a custom `DavFileSystem` for the
virtual JKSV view. Config by env (same names as the prototype):
`SAVESYNC_TOKEN` (device bearer token, required), `SAVESYNC_USER`/`SAVESYNC_PASS`
(web UI + WebDAV basic auth), `SAVESYNC_KEEP` (revisions per save, default 30),
`SAVESYNC_MAX_MB` (default 512), `SAVESYNC_LISTEN` (`:8080`), `SAVESYNC_DATA` (`/data`).
Container runs as uid 1000 by default; `PUID`/`PGID` honoured via compose `user:`.

### Storage

```
/data/profiles.json                 {profiles:[{id,name}], map:[{device,uid,profile,nickname}]}
/data/titles.json                   {"<title>": {"name": "...", "aliases": ["JKSV folder names"]}}
/data/saves/<profile>/<title>/meta.json
/data/saves/<profile>/<title>/r<rev>.zip
/data/tmp/
```
`meta.json`: `{profile, title, rev (head), next_rev, history:[{rev, zip_sha, content,
size, saved_at, uploaded_at, device, uid, note}]}`. Writes are atomic (tmp + fsync +
rename); one mutex per save; revision numbers are never reused; retention keeps the newest
`KEEP` revisions (head always kept).

### API `/api/v2` (Bearer token, or Basic auth for the web UI)

| Method | Path | Notes |
|---|---|---|
| GET | `/ping` | `{ok, version, time}` |
| POST | `/devices/register` | body `{device, users:[{uid, nickname}]}` → `{map:[{uid, profile, name}]}` |
| GET | `/profiles` | profiles + mappings (web UI) |
| PUT | `/profiles/map` | body `{device, uid, profile}` (web UI re-map; creates profile if new) |
| GET | `/saves[?profile=]` | heads: `{profile, profile_name, title, title_name, rev, content, zip_sha, size, saved_at, device, revisions, lease?}` |
| GET | `/saves/{profile}/{title}` | meta + history |
| GET | `/saves/{profile}/{title}/data[?rev=N][&force=1]` | zip. Headers `X-Save-Rev`, `X-Save-Sha256` (zip), `X-Save-Content`. 423 if leased by another device (head only, unless force) |
| PUT | `/saves/{profile}/{title}/data` | body zip. Required: `X-Save-Sha256`, `X-Save-Content`, `X-Save-Base-Rev`, `X-Device`. Optional: `X-Save-Force: 1`, `X-Saved-At`, `X-Title-Name` (URL-escaped) |
| POST/DELETE | `/saves/{profile}/{title}/lease` | 10-minute lease for `X-Device`; 423 if held by another |
| POST | `/saves/{profile}/{title}/rollback?rev=N` | copy of rev N becomes the new head |
| DELETE | `/saves/{profile}/{title}/revs/{rev}` | delete non-head revision |
| PUT | `/titles/{title}` | `{name}` (sysmodule reports names; also used for JKSV aliases) |

PUT checks, in order: lease (423 unless force) → stream to tmp with size cap (413) →
zip_sha matches header (400) → valid zip with valid `.nx_save_meta.bin` whose
applicationID equals `{title}` (400) → recompute content hash, must equal `X-Save-Content`
(400) → under the save mutex: if content == head.content → `200 {unchanged:true, rev}`;
if `!force && base != head.rev` → `409 {rev, device, saved_at, content}`; else new revision.

### WebDAV view for JKSV (`/dav`, Basic auth)

JKSV config `sdmc:/config/JKSV/webdav.json`:
`{"origin":"http://<nas>:8080","basepath":"dav","username":"…","password":"…"}`.
JKSV lists `basepath/`, finds/creates the folder for a game by its *path-safe title*
(ASCII-sanitised name; for names that cannot be sanitised, e.g. Chinese, or with JKSV's
"use title IDs" option, it is the 16-digit **uppercase** title id), then PROPFIND
(Depth 1), PUT, GET, DELETE, MOVE inside it, using the `href`s of the listing as URLs.

Virtual tree:
- `/dav/` lists one folder per title that has saves, named by the title id in uppercase,
  plus one folder per known alias (JKSV folder names seen before, and the ASCII-safe title
  name if one exists). Folders created by JKSV (MKCOL) with unknown names are remembered as
  pending aliases (empty folder until something is uploaded).
- `/dav/<folder>/` lists every revision of every profile of that title as
  `"<profile name> - <YYYY.MM.DD @ HH.MM.SS> r<rev>.zip"` (saved_at, server local time;
  `/` and `:` never appear in names). Sizes and `getlastmodified` are real.
- GET of a listed file → that revision's zip.
- PUT of a `.zip` into any folder → ingest: validate zip + meta; title = meta.applicationID
  (the folder becomes an alias of that title); profile from meta.accountID / nickname (§1);
  device `jksv`; base = current head, i.e. a JKSV upload always becomes the new head (force
  semantics; the previous head stays in history). Response 201. A zip without valid meta →
  415. Non-zip files → 415.
- DELETE of a file → delete that revision (403 if it is a head). DELETE of a folder → 403.
- MOVE (JKSV rename) → 403. MKCOL inside a title folder → 403.
- The listing must satisfy JKSV's parser: each `<D:response>` has `<D:href>` and
  `<D:propstat><D:prop><D:resourcetype>` as direct children; files have
  `<D:getcontentlength>`.

### Web UI
Same as the prototype (saves table, history, download, rollback, delete) plus: profiles
page (rename profile, re-map device users), JKSV config hint.

## 4. Switch client behaviour

### Prompts (the user's requirement)
- **Game launch**: compare local save with the server head. If the server has a newer
  version (`remote_changed && !local_changed`), show:
  `云端有新存档 · <游戏名> · 来自 <device>，<相对时间>` → **[更新并重启游戏]** / **[使用本机存档]**.
  If both changed: conflict wording, same buttons ("使用云端存档（本机存档会备份）").
  A game cannot be paused before it reads its save (Atmosphère's dmnt holds the
  create-process hook), so "update" = terminate the game, write the save, relaunch it
  (`nsdevLaunchApplicationForDevelop`; if relaunch fails show "已更新，请重新打开游戏").
  The zip is usually already prefetched at idle, so this takes a few seconds.
- **Game exit**: if the local save changed since the last sync, show
  `上传存档到云端？ · <游戏名>` → **[上传]** / **[不上传]** / **[总是上传此游戏]**.
  If the server also moved meanwhile: `云端存档已被 <device> 更新` → **[覆盖云端]** / **[不上传]**.
- Per game policy (overlay/config): `ask` (default) | `always` | `never`, separately for
  download-on-launch and upload-on-exit. Global `enabled` switch.
- While a popup is visible, input to the game/HOME menu is blocked
  (`hidsysEnableAppletToGetInput(false, aruid)` for the application and HOME applets,
  restored afterwards). A popup times out after 30 s → the safe choice (no download; at
  exit: no upload, the save stays "pending upload" and is asked again next exit).
- First contact (save exists locally and on the server, never synced on this console):
  identical content → silently adopt; empty local save → treat as "server newer";
  otherwise conflict prompt.

### Which user
On launch use `accountGetLastOpenedUser`; if that fails, every local user that has a save
for the title. On exit, every user whose save for that title changed.

### Idle (no application running)
At boot (retried every 60 s for ~15 minutes while the server cannot be reached), 10 s after
each wake from real sleep (5 tries; reported by the psc sleep recorder, falling back to a 100 ms nap that took 10 s or more) and when
the overlay asks (sync / pair / config), never periodically: a pass every few minutes
kept the console from reaching sleep when it was put to sleep from the HOME menu, so sleep
drained the battery. A pass registers users, refreshes heads, and
**prefetch** zips of heads that are newer than our base (into `work/cache/`, verified by
sha256), so launch-time updates are fast. No popups and no automatic uploads at idle,
except saves whose upload policy is `always` and that are "pending upload".

### Safety rules (unchanged from v1)
- Before overwriting a local save: back it up as a JKSV zip to `work/backups/` (keep 5 per
  save). Write = clear + extract + commit (commit after every file, save journals are
  small) + verify content hash. On failure: restore the backup; if that fails too, mark the
  save `blocked` (never uploaded until a successful download).
- Download is verified (zip sha256 header, zip CRCs, content hash header) before touching
  the local save. Zip entry names are validated (no `..`, absolute, `\`, `:`), total size
  capped.
- A conflict is never resolved automatically.

### Client state (`work/state.json`)
Per `(uid, title)`: `profile, base_rev, base_content, local_content (hash at last sync),
status (synced|pending_upload|update_available|conflict|locked|error|blocked),
remote_rev, remote_device, remote_saved_at, last_sync, error, policy_down, policy_up`.

Decisions are pure functions of `(local_content, state, remote_head)`:
- `local_changed = local_content != state.local_content`
- `remote_changed = head.rev != state.base_rev && head.content != state.base_content`
- launch: `!local_changed && remote_changed` → Update; both → Conflict; else none.
- exit: `local_changed && !remote_changed` → Upload; both → Conflict; else none.

### Sysmodule ↔ core boundary (C ABI, JSON in/out like YomiNX)
The Rust core does: config, state, HTTP, zip/meta, hashing, decisions, backups, prefetch
cache, status file. The C shell does: libnx services, enumerating saves
(`fsOpenSaveDataInfoReader`), user nicknames (`accountGetProfile`), game names
(`nsGetApplicationControlData`), mounting a save as `svsync:/` (`fsOpenSaveDataFileSystem`
+ `fsdevMountDevice`), commit, extra data → meta bytes, pm polling, terminate/relaunch,
popup drawing and input. The core reaches files and sockets only through the host ABI in
`core/host/host.h` (POSIX in `host.c`, identical on macOS and Switch), so struct layouts
of newlib vs macOS never matter to Rust.

Exported functions (all return a heap JSON string freed with `ss_free`, or an int):
```
ss_open(work_dir, config_path) -> handle | NULL
ss_register(h, users_json)            users_json: [{"uid","nickname"}]
ss_refresh(h) -> json                 heads + network status
ss_check_launch(h, save_json) -> json save_json: {uid,title,title_name,nickname,root}
ss_check_exit(h, save_json) -> json   decision: {"action":"none|update|upload|conflict|...", texts…}
ss_apply_update(h, save_json, commit_cb, cb_ctx) -> json
ss_upload(h, save_json, meta_b64, force) -> json
ss_prefetch(h) -> json
ss_set_policy(h, uid, title, down, up)
ss_command(h, line) -> json           overlay commands: sync | history u t | restore u t rev | keep_local u t | use_server u t | policy u t down up | pause | resume
ss_status(h) -> json
ss_close(h)
```

### Overlay (Ultrahand)
Reads `work/status.json` (and `history.json`), writes command files to `work/cmd/*.cmd`
which the sysmodule polls every second. Screens: status list (per game: state, local/cloud
time, device), game page (policy toggles, upload now, download now, history → restore),
global pause/resume, server status.

Paths on SD: `sdmc:/config/SaveSquirrel/` = `config.ini`, `state.json`, `status.json`,
`history.json`, `log.txt`, `cmd/`, `cache/`, `backups/`, `tmp/`.
`config.ini`: `server=http://192.168.x.x:8080`, `token=…`, `device=switch-oled`,
`idle_interval=300`, `relaunch=1`, `enabled=1`.

## 5. Acceptance criteria

Server (`cargo test` + `tools/smoke.sh` against Docker):
- all v1 smoke behaviours (auth, upload, dedup by content, 409, force, 423 lease, download
  integrity, rollback, retention, persistence, path safety);
- profile mapping: two devices with different uids but the same nickname share a save; re-map works;
- JKSV view: listing parses with JKSV's rules; JKSV-style PUT (zip with meta, nickname file
  name) becomes a new head for the right profile/title; GET of a listed revision returns the
  exact zip; DELETE head → 403, non-head → removes it; a zip produced by the core restores in
  JKSV (layout + meta) — checked by structure;
- uppercase-title-id folder and alias folders both work.

Core (`cargo test` host + `savesync-cli selftest <server> <token>` against Docker):
- unit: sha256, content hash dir == zip, deterministic zip, meta encode/decode, unsafe names,
  size cap, foreign zip (python zipfile) readable;
- e2e with 3 simulated consoles (different uids, same nickname): first upload; second
  console empty save → update decision → apply; launch/exit decisions for every branch;
  conflict both ways (keep local / use server); lease 423; history + restore; first-contact
  identical → adopt; first-contact different → conflict; failed write → backup restored;
  sticky failure → blocked → recovers; offline server → status offline, nothing touched;
  a JKSV-style upload through `/dav` shows up as "update available" on consoles;
- builds as staticlib for `aarch64-nintendo-switch-freestanding`.

Switch (built in the `nxzoo-build` image; hardware test by the user):
- sysmodule `exefs.nsp` + `toolbox.json`; overlay `.ovl`; install layout under `out/`;
- on hardware: launch prompt, exit prompt, relaunch, input blocking, overlay screens.

## 6. Switch shell details (phase 3)

### Never touch a save the game may be using
- **Launch check does not mount.** The decision uses the *scan cache*: the content hash
  last computed for that save while no game was using it (`scan_content`, `scan_commit_id`
  in state). `ss_check_launch` accepts save_json **without `root`** and then uses the scan
  cache; with no scan yet it returns `action:"none", reason:"not scanned"`.
- **Scanning**: the shell reads `FsSaveDataExtraData` (no mount needed) for every account
  save and compares `commit_id` (+ `timestamp`) with the cached one; only changed saves are
  mounted and hashed, via `ss_scan(h, save_json_with_root, commit_id)`. Scans run at boot,
  after **every** application exit (all saves, because JKSV or other tools may run as the
  application and change other games' saves), and at idle intervals. Mounting only happens
  while no application is running.
- **Update at launch** = popup → on "update": `pmshellTerminateProgram(program_id)`, wait
  until `pmdmntGetApplicationProcessId` fails (≤10 s), mount, `ss_apply_update`, unmount,
  then relaunch (`nsdevLaunchApplicationForDevelop(&pid, app_id, 0)` if `relaunch=1`;
  on failure, or with relaunch off, show an info popup "已更新，请重新打开游戏").
- **Exit**: when the application process disappears, wait 1 s, scan all saves, then for
  every save of that title whose content changed: mount → `ss_check_exit` → popup → act.
- Overlay commands needing a mount are executed only while no application is running
  (queued otherwise, status shows "waiting for game to close").

### Users
- uid string = lowercase hex of the 16 raw bytes of `AccountUid` in memory order (same
  bytes as `.nx_save_meta.bin` accountID).
- Launch user: `accountGetLastOpenedUser`; if it fails or has no save for the title,
  check every user with a save for the title (one popup per user that needs it).
- Register users (`ss_register`) at boot and when the user list changes.

### Popup
- Separate managed vi layer created only while a popup is shown, destroyed afterwards
  (free the framebuffer). Size about 640×360 centered (RGBA4444, double buffered), drawn
  with the system shared fonts (`plGetSharedFontByType`: Standard + ChineseSimplified +
  NintendoExt) via stb_truetype. Same vi/hid techniques as libtesla (`viCreateManagedLayer`,
  `viSetLayerZ`, add to layer stacks incl. Screenshot/Recording, `hidsysEnableAppletToGetInput`
  to block input to the application and HOME applets while visible).
- Content: title, body (wrapped), buttons from the decision's `prompt`. D-pad/stick
  left-right selects, A confirms, B = default "safe" button. Countdown on the default
  button; timeout → `prompt.default`.

### Sysmodule
- Program id `0x420000000000535A`, `boot2.flag`, `toolbox.json` for Ultrahand.
- Heap ≈ 6 MB inner heap; socket config with small buffers; `fsdevMountSdmc`.
- Main loop: 100 ms poll of the application pid; 1 s poll of `cmd/`; idle timer.
- Logs to `sdmc:/config/SaveSquirrel/log.txt` (core logger).

### Overlay (Ultrahand, C++, libultrahand v2.5.4 vendored)
- Reads `status.json` / `history.json`, writes `cmd/<timestamp>.cmd`. Screens: main list,
  game page (policy down/up cycle ask/always/never, upload now, download now, history →
  restore), pause/resume, sync now, server/status info. Refreshes every second.

### Install layout produced by the build (`out/`)
```
atmosphere/contents/420000000000535A/exefs.nsp
atmosphere/contents/420000000000535A/flags/boot2.flag
atmosphere/contents/420000000000535A/toolbox.json
switch/.overlays/SaveSquirrel.ovl
config/SaveSquirrel/config.ini.example
```

## 7. On-console setup (pairing)

Goal: configure a console entirely from the Ultrahand overlay — no hand-written
`config.ini`, no typing a long token. The overlay has no system keyboard, so input is
numbers only (D-pad editors): server IP + port and a 6-digit pairing code.

### Server
- Per-device tokens in `/data/devices.json`: `[{device, token_sha256, created, last_seen}]`.
  API auth accepts the master `SAVESYNC_TOKEN` **or** any device token (sha256 compare,
  constant time). `last_seen` updated at most once a minute.
- `POST /api/v2/pair/start` (Basic auth, web UI) → `{code:"123456", expires}`: 6 random
  digits, valid 10 min, single use; starting a new code invalidates older unused ones.
- `POST /api/v2/pair` (no auth) body `{code, device}` → `200 {token, device}`; the token is
  32 random bytes hex, shown only once. Wrong/expired code → 403. Brute force guard: at
  most 5 failed attempts per minute (global) → 429; a code is burnt after 5 wrong tries
  against it. If `device` is already registered it gets a new token (old one revoked).
  Device name rules: 1–32 chars, trimmed, no control chars or `/`.
- `GET /api/v2/devices` (Basic) list without token hashes; `DELETE /api/v2/devices/{device}`
  (Basic) revokes. A revoked token → 401 with `{"error":"device revoked"}`.
- Web UI: "设备" section: button "添加 Switch" shows the code large with a countdown and
  the steps ("在 Switch 上打开 Ultrahand → SaveSquirrel → 设置"), device list with
  last seen + revoke.

### Core
- `ss_open` succeeds without `config.ini` (or with server/token missing): **unconfigured**
  mode. In that mode decisions return `action:"none", reason:"not configured"`, network
  calls are skipped, commands still work.
- `config.ini` is written only by the core (atomic write), keys: `server`, `token`,
  `device`, `enabled`, `relaunch`, `idle_interval`. Changes apply immediately (reload
  in-process), no restart.
- New overlay commands:
  - `pair <server_url> <code>` → POST `/api/v2/pair` with `{code, device}` (device = configured
    device, else the default device name, else `switch`); on success write server+token
    (+device), reload, register users, refresh. Result in status `pair`.
  - `config <key> <value>` for `enabled` (0/1), `relaunch` (0/1), `idle_interval` (seconds,
    60–86400), `device` (name rules above; renaming keeps the token — the server maps tokens
    by sha, so a rename is only a label change locally; send `X-Device` with the new name),
    `server` (changing the server clears the token → unconfigured until paired again).
  - `device_default <name>`: the shell passes the console's own name at boot
    (`setsysGetDeviceNickname`); used when `device` is unset.
  - `test` → ping, result in status `test`.
  - `unpair` → clear token (keep server/device).
- status.json gains: `configured` (bool), `config: {server, device, enabled, relaunch,
  idle_interval, token_set}` (never the token), `pair: {state: idle|working|ok|error,
  error, at}`, `test: {state, error, at, latency_ms}`, `auth_error` (true after a 401, e.g.
  revoked → overlay shows "需要重新配对").

### Sysmodule
- Opens the core even when unconfigured; the cmd/ poll and status run in every mode.
- At boot sends `device_default <nickname>`.
- Reads `idle_interval` / `relaunch` from the core's status (not from config.ini itself),
  so overlay changes apply without reboot.

### Overlay "设置" page (main list: first item "设置"; a red banner "未配置 → 设置" when
`configured` is false, "需要重新配对" when `auth_error`)
- 服务器: shows the server URL and opens a chooser (phase 7): **键盘输入** = on-screen keyboard
  (rows `1-0`, `q-p`, `a-l -`, `z-m . :` and 删除/清空/保存; D-pad moves with repeat, A types,
  Y backspace, X clear, + save, B cancel) for `host[:port]`, host = `a-z 0-9 . -` labels of
  1-63 chars without a leading/trailing `-`, port 1-65535, sent as `config server http://…`;
  **数字输入** = the IP editor below. Saving returns to 设置. IP editor page: 4 octets + port, D-pad left/right moves
  the field, up/down changes the value (hold to repeat), number fields wrap; A = save
  (sends `config server http://…`), B = cancel. Pre-filled with the current server or
  `192.168.1.x:8080`.
- 配对: 6-digit editor (same widget) → `pair <server> <code>`; shows pair state live
  (配对中… / 已配对 / 失败: reason).
- 设备名称: cycles through presets (console name from `device_default`, "Switch",
  "Switch OLED", "Switch Lite", "Switch 2") with an optional number suffix 1–9 →
  `config device …`.
- 启用同步 on/off, 游戏更新后自动重开 on/off (仅固件 ≤17.0.1; on ≥18.0.0 shows 不支持, not togglable), 空闲检查间隔 cycle
  5/15/30/60 分钟.
- 测试连接 → `test`, shows result + latency. 取消配对 → `unpair` (confirm).

## 8. Sync groups and NX2Apple (phase 6)

Goal: the owner decides which consoles share saves, instead of automatic grouping by
nickname; and NX2Apple (nxnative on Mac/iPhone) joins a group through its own
`save.dmsync` files on a separate WebDAV folder.

### 8.1 Groups (互通组)

- A **group** is what §1 called a profile: same ids, same storage
  (`/data/saves/<group>/<title>/`), same `profiles.json` (`profiles` = groups, `map` =
  members). No data migration; the Switch API is unchanged (`/devices/register` still
  answers `{map:[{uid, profile, name}]}`, `profile` = group id). Only the web UI and the
  docs say 组/group.
- A **member** is a (device, uid) pair (one user on one console), shown as
  `<device> · <nickname>`. A console with one user looks like device-level grouping;
  family members on the same console can sit in different groups.
- **Pairing picks the group.** `POST /api/v2/pair/start` takes an optional body
  `{group: "<id>"}` (an existing group) or `{group_name: "<name>"}` (create one). The code
  remembers it; on redeem the device record stores `pending_group`. At
  `/devices/register`, an unknown (device, uid) goes:
  1. to `pending_group` if the device has one and none of its users is mapped yet
     (the first user registered after pairing; `pending_group` is then cleared);
  2. otherwise to a **new group of its own**, name `"<device> · <nickname>"`, id
     `g-<8 hex>`. Nothing is shared until the owner says so.
  Nickname matching is no longer used for consoles.
- **JKSV uploads** (WebDAV `/dav` PUT): uid known on any member → that member's group;
  else the nickname from the file name equals the nickname of exactly one member → that
  member's group; else group `jksv` (name "JKSV 上传", created when first needed).
- **Moving a member**: `PUT /api/v2/profiles/map {device, uid, profile, carry}`.
  `carry` (default true): for every title the old group has and the new group lacks, the
  old head is copied into the new group as its first revision (same zip, device = the
  original device, note `"并入自 <old group name>"`). Titles both groups have are left
  alone; the console sees a different head at its next launch and decides with the
  normal rules (core fix below). The old group keeps its saves.
- **Groups API** (Basic auth): `GET /api/v2/groups` → `[{id, name, members:[{device, uid,
  nickname, last_seen}], nx2apple: bool, titles, size}]`; `POST /api/v2/groups {name}`;
  `PUT /api/v2/groups/{id} {name}`; `DELETE /api/v2/groups/{id}` only when it has no
  members, is not the NX2Apple group and has no saves (409 otherwise).
- **Core fix** (needed for safe moves): `SaveState.profile` records the group the base
  belongs to. If the mapped group of a uid is not the state's `profile` (non-empty), the
  base is reset (`base_rev`, `base_content`, `local_content`, `remote_*`, `last_sync`,
  `status`, `error`; policies, names and `scan_content` kept) before deciding, so the
  first-sync rules of §4 apply: identical → adopt silently; empty local → update prompt;
  different → conflict prompt. Never a silent overwrite.

### 8.2 `save.dmsync` codec (server/src/dmsync.rs)

Format (nxnative `dm/host/save_sync.c`; verified against two real files), little-endian:
- header, 144 bytes: `"DMSYNC1\n"`, u32 version = 1, u32 entry count, 32 ASCII lowercase
  hex = the first 16 bytes of the SHA-256 below (all zero bytes when the save has no
  file), i64 `saved` (unix s), `char title[24]` (16 uppercase hex + NULs), `char
  device[64]` (NUL-padded).
- entry: 24-byte header `u8 type (1 folder, 2 file), u8 0, u16 path_len, u16 guest_len,
  u16 0, u64 size (0 for folders), i64 mtime`, then the path (`save/...` or
  `save_device/...`, `/` separators), the guest name, the contents.
- end: `"DMSYNCE\n"` and EOF.
- hash: SHA-256 over, per entry in file order, the entry header's **first 16 bytes**
  (mtime excluded), the path, the guest name, the contents.
- order (needed to reproduce a hash): depth first, a folder's entry before what it
  holds, names compared as bytes (strcmp), `.DS_Store` skipped; `save` then `save_device`.
- guest name: when non-empty it is the name the game sees for the **last path
  component** (the host could not store it); the path otherwise uses the host name.

Decode = verify everything (magic, version, counts, types, folder size 0, path safety: no
empty/`.`/`..` components, no leading `/`, no NUL, must start `save/` or `save_device/`,
size caps `SAVESYNC_MAX_MB` and 20 000 entries, hash, end marker, nothing after it). A file
that fails anything is rejected whole. `save_device/` entries are dropped (§1: account
saves only) and logged; no `save/` file at all → reject (422).

Encode (server → NX2Apple) from a revision's zip: all of the save's folders as explicit
entries (implied ones synthesised, explicit empty ones kept), paths prefixed `save/`,
guest names empty, every mtime and `saved` = the revision's `saved_at`, title = the title
id, device = `"SaveSyncNX"` (legacy name kept on the wire). So a save that went NX2Apple → server → NX2Apple comes back
with the **same hash**, and NX2Apple sees "unchanged" (it compares hashes, not bytes).

To zip (NX2Apple → server): the deterministic JKSV zip of §2 (guest names applied to the
last component). Meta: a copy of the group head's `.nx_save_meta.bin` when one exists,
else a fresh one (JKSV v1, applicationID = title, saveType 1 account, uid 0, sizes 0).

### 8.3 NX2Apple WebDAV folder (`/nx2apple/`)

- Settings (`profiles.json` → `"nx2apple": {"group": "<id>"}` or absent = off). The
  when off, `/nx2apple/` is a read-only root (OPTIONS/PROPFIND/GET) with one file `未启用-请在网页的连接页选择组.txt` explaining how to turn it on; writes are 403, anything else 404. Basic auth like `/dav`.
- Tree, mirroring an NX2Apple cloud-save folder (`<folder>/<TITLE ID>/save.dmsync`):
  - `/nx2apple/` lists one folder per title with a head in the group (16 uppercase hex),
    plus folders created by MKCOL (remembered per group in `nx2apple.json` `{folders:{<group>:[..]}}`, empty until a PUT). Root-level `.DS_Store`, `._*`, `*.part`, `*.tmp` are accepted as scratch files (1 h).
  - `/nx2apple/<TID>/save.dmsync` is generated from the group head (cached in
    `/data/nx2apple-cache/`, key = group + title + head rev + content). Real size,
    `getlastmodified` = head `saved_at`, ETag = head content hash. The file always shows
    the newest revision, whoever uploaded it: that is how a newer Switch save reaches
    NX2Apple.
- Writes:
  - PUT `save.dmsync` → ingest (below). PUT of any other name inside a title folder
    (`.part`, `._*`, temp names) is kept as a scratch file in `/data/tmp/nx2apple/`
    (listed, readable, deletable, expires after 1 h); MOVE of a scratch file onto
    `save.dmsync` → ingest. Clients that write a temp file and rename it work.
  - DELETE or MOVE of `save.dmsync` → 403. DELETE of a title folder → 403.
  - LOCK/UNLOCK accepted (in-memory locks), PROPPATCH accepted and ignored, so macOS
    and iOS WebDAV clients can write.
- **Ingest**: decode (§8.2; 400/422 on failure, nothing stored); header title and folder
  must equal (400); leased by a Switch → 423 (NX2Apple retries on its next start or save);
  content equal to the head → 201, no new revision; otherwise a new head with device
  `NX2Apple`, note `"NX2Apple (<header device>)"`, `saved_at` = header `saved` (now if 0),
  force semantics (the previous head stays in history).
- **Coalescing**: NX2Apple sends a few seconds after every in-game save. If the current
  head came from `NX2Apple` less than 15 minutes ago (by `uploaded_at`), the new upload
  replaces it: new rev number, the replaced NX2Apple revision is dropped from history
  (rev numbers still never reused). A Switch or JKSV revision is never replaced.
- Conflicts are NX2Apple's own (it asks when both its save and the cloud file changed
  since its last sync); the server keeps every replaced head in history either way.

### 8.4 Web UI

- 「互通组」page replaces the profiles page: one card per group (rename, delete when
  allowed), its members (`<device> · <nickname>`, last seen) each with a group selector
  ("移到…", "新建组…", checkbox "带上本组没有的游戏存档" = carry), and an NX2Apple line on the
  group that has it.
- 「添加 Switch」: a group selector before the code is shown (an existing group or
  "新建组：<name>"; default "新建组").
- 「NX2Apple」card: group selector or 关闭, the URL `http://<host>:<port>/nx2apple/`, and
  the steps (a WebDAV file app on iPhone, e.g. FE File Explorer / Owlfiles, connect to that
  URL with the web login; in NX2Apple choose that folder as the cloud-save folder).
- Saves table: column 「组」 instead of profile.

### 8.5 Acceptance

- Existing tests stay green (server, core, cli selftest, smoke, hosttest).
- Server tests: register with/without pending group; new member gets its own group;
  move with and without carry; carry copies only missing titles; group delete rules;
  JKSV mapping order; `/nx2apple/` off → 404; dmsync encode/decode round trip (nested and
  empty folders, Unicode names, empty files, guest names) with hash equality; corrupt
  files rejected (bad magic, wrong hash, truncated, trailing bytes, `..` path, folder
  with size); `save_device`-only → 422; PUT ingest → new head visible in `/saves` and in
  `/dav`; identical PUT → no revision; Switch lease → 423; coalescing replaces only an
  NX2Apple head younger than 15 min; Switch upload → `/nx2apple/<TID>/save.dmsync`
  changes and decodes to the new content; temp-file PUT + MOVE ingests.
- Optional real-file test: `SAVESYNC_DMSYNC_FIXTURES=<dir>` with `*/save.dmsync` files:
  decode → zip → encode reproduces each file's header hash. Fixtures are never committed.
- Core test: a uid moved to another group → identical save adopted, different save →
  conflict, empty → update; policies survive.

### 8.6 Web UI redesign and save management (replaces §8.4's layout; §8.4's content stays)

Goals: calm, readable, works on a phone and a desktop, no external assets (the NAS may be
offline): plain HTML/CSS/JS served by the server, may be split into a few files under
`server/web/` (embedded at build time like today). Chinese UI. Light and dark (follows
the system). No framework, no CDN.

**Layout**: a top bar (name, server status dot, current host) and a section switcher —
a left sidebar on wide screens, a bottom tab bar on phones. Sections:

1. **概览** — cards: devices (online = seen < 5 min, with last seen), groups count,
   storage used (total and per group), and **最近活动**: the last 30 events (uploads,
   rollbacks, deletions, pairings, moves, NX2Apple uploads, refused uploads 409/423) with
   device, game, group, relative time. Leased saves listed with "解除占用".
2. **存档** — the save manager:
   - list of games (title name + id, cover not required), grouped or filterable by group;
     search box (name or id); filter chips for group and device; sort by last saved / name /
     size. Each row: game, group, head rev, last saved (relative + absolute on hover), by
     which device, size, revisions count, lease badge.
   - game detail (a drawer on desktop, a full page on phone), per group:
     - head summary and actions: 下载 zip, 下载 save.dmsync, 上传存档 (zip or dmsync; becomes the
       new head with device `web`), 复制到其他组 (head → another group's new head), 解除占用,
       删除此游戏在本组的全部存档 (type the game name to confirm; data moved to
       `/data/trash/<date>/`, purged after 30 days).
     - revision timeline: rev, saved_at, uploaded_at, device, size, note, pinned flag;
       per revision: 下载, 恢复为最新 (rollback), 对比 (with the head or another rev),
       置顶保留 / 取消 (pinned revisions are exempt from retention), 备注 (edit note), 删除
       (not head; pinned asks twice).
     - compare view: files added / removed / changed (size and sha256 per file), totals.
3. **互通组** — §8.1 content as cards: group name (inline rename), members
   `<device> · <nickname>` with last seen and a "移到…" menu (with the carry checkbox),
   game count and size, NX2Apple badge. "新建组" button. Delete only when allowed (the
   disabled button says why).
4. **设备** — paired consoles: name, members (users), group(s), last seen, revoke (confirm).
   "添加 Switch" opens a dialog: pick group (existing / 新建组) → big 6-digit code with a
   countdown and the three steps.
5. **连接** — JKSV (WebDAV `/dav`, copyable `webdav.json`), NX2Apple (§8.4 card: group
   selector or 关闭, URL, steps for an iPhone WebDAV file app), server info (version,
   data dir, retention `SAVESYNC_KEEP`, max size).

Interaction rules: every destructive action has a confirm dialog naming the object;
toasts for results (and the server's error message on failure); no full-page reloads
(fetch + re-render the affected section); auto refresh of 概览 and the open game every
30 s while the tab is visible; keyboard accessible; touch targets ≥ 40 px; tables become
stacked cards under 700 px.

**New server API** (Basic auth; all under `/api/v2`):
| Method | Path | Notes |
|---|---|---|
| GET | `/activity?limit=N` | events from an append-only `/data/activity.jsonl` (rotated at 1 MB, keep 1 old). Every mutating path appends: `{at, kind, device, group, title, rev, detail}` |
| GET | `/saves/{g}/{t}/data?format=dmsync[&rev=N]` | revision as `save.dmsync` (§8.2 encode) |
| PUT | `/saves/{g}/{t}/upload` | body zip or dmsync (sniffed by magic), device `web`, force semantics, same validation as the device PUT / §8.3 ingest |
| POST | `/saves/{g}/{t}/copy {to_group}` | head → new head in `to_group` (device `web`, note `"复制自 <group name>"`) |
| DELETE | `/saves/{g}/{t}/lease` with Basic auth | clears any lease (admin) |
| DELETE | `/saves/{g}/{t}` `{confirm: "<title id>"}` | moves the folder to trash |
| PUT | `/saves/{g}/{t}/revs/{rev}` `{note?, pinned?}` | edit note / pin |
| GET | `/saves/{g}/{t}/diff?a=N&b=M` | `{added:[{path,size}], removed:[…], changed:[{path,size_a,size_b}], same:N}` |
| GET | `/stats` | storage per group and title, device online state |
Retention (§3) skips pinned revisions; `meta.json` history entries gain `pinned` (default
false) — backward compatible.

### 8.7 Deleting members, devices and groups

- **Delete a member** (one user on one console): `DELETE /api/v2/members` `{device, uid}`
  (Basic). Removes the mapping only; the group's saves stay. If that console registers the
  uid again later it is a new member (own group, §8.1). The console's local state is
  harmless: its next register maps the uid to a group whose head it has no base for, so the
  first-sync rules apply. Activity kind `member_delete`.
- **Delete a device**: `DELETE /api/v2/devices/{device}?purge=1` (Basic) = revoke its token
  (as today) + remove all its members + its `pending_group`. Without `purge` the old
  behaviour (revoke only) is kept. Consoles that registered with the master token and have
  no pairing record can be deleted the same way (members only). Activity `device_delete`.
- **Delete a group with its saves**: `DELETE /api/v2/groups/{id}` `{with_saves: true,
  confirm: "<group name>"}` moves every save of the group to trash (§8.6) and deletes it;
  still refused (409) while it has members or is the NX2Apple group.
- **Empty groups**: both member and device deletion accept `drop_empty_groups: true`:
  groups left with no members are then deleted — with their saves moved to trash — except
  the NX2Apple group and group `jksv`. The response lists what was deleted.
- **Bulk**: `POST /api/v2/devices/delete` `{devices:[...], purge: true, drop_empty_groups}`
  for the UI's multi-select; same rules per device, one activity entry each.
- **UI**: 设备 page: per-device "删除设备" (confirm names the device and lists its users),
  checkboxes + "删除所选 (N)" bar, checkbox "同时删除变空的组（存档移入回收站，30 天内可恢复）".
  互通组 page: per-member "删除" (confirm names `<device> · <nickname>`), group delete offers
  "连同存档删除" when it has saves (type the group name).

## 9. Public service: accounts, admin, game library, play time (phase 7)

Goal: one server can be offered to other people on the internet. Everyone has an account
with their own consoles, groups and saves; an administrator manages accounts and the
server; and the save manager grows into a Steam-like library: scraped game metadata
(names, icons, banners, publisher, release date, description, screenshots) and play-time
records with charts, viewable grouped by collection, sync group, console or player.

### 9.1 Accounts and tenants

- **Tenant = one account's data**, laid out exactly like the pre-phase-7 data root:
  `/data/users/<user id>/{profiles.json, titles.json, saves/, devices.json, revoked.json,
  activity.jsonl, nx2apple.json, nx2apple-cache/, trash/, tmp/, playtime/, collections.json}`.
  All of §1–§8 applies per tenant unchanged (a `Tenant` holds that account's `Store`,
  pairing records, JKSV and NX2Apple DAV handlers). Tenants are opened lazily and cached.
- `/data/accounts.json`: `{users:[{id, username, display, role: "admin"|"user",
  pw (argon2id PHC string), env_password, dav_sha, created, last_login, disabled,
  quota_mb (0 = default), max_devices (0 = default)}], settings:{registration:
  "open"|"invite"|"closed", default_quota_mb, default_max_devices, site_name},
  invites:[{code, created, expires, uses_left, note, created_by}]}`. Atomic writes.
  User id `u-<8 hex>`; username `[a-z0-9_.-]{3,32}` (stored lowercase, unique);
  password 8–128 chars.
- **Migration** (first start without `accounts.json`): an admin account is created from
  `SAVESYNC_USER` (with `env_password: true`: `SAVESYNC_PASS` keeps working until the admin
  sets a password in the UI) and every legacy data entry at the data root (the files and
  folders listed above) is moved (rename, same filesystem) into `/data/users/<admin id>/`.
  Nothing else changes for existing consoles, JKSV or NX2Apple configs.
- **Credentials**
  - Web: `POST /api/v2/auth/login {username, password}` → cookie `ss_session` (32 random
    bytes, HttpOnly, SameSite=Lax, Secure when the request came over https or
    `SAVESYNC_PUBLIC_URL` is https), 30-day sliding expiry, stored as sha256 in
    `/data/sessions.json`. Cookie-authenticated requests other than GET/HEAD need the header
    `X-SaveSync: 1` (CSRF: a cross-site form cannot set it).
  - WebDAV (`/dav`, `/nx2apple`) and scripts: Basic auth with the username and either the
    **WebDAV password** (random, shown once in 账号/连接, regenerate any time; stored as
    sha256) or the login password (argon2-checked, results cached 10 min by sha256 of the
    pair). For the migrated admin `SAVESYNC_USER`/`SAVESYNC_PASS` keep working while
    `env_password`.
  - Consoles: Bearer device token. New tokens are `<user id>.<64 hex>` so the tenant is known
    without a global index; legacy tokens (plain hex) and the master `SAVESYNC_TOKEN` belong
    to the migrated admin. Disabled accounts: every credential gets 401 `account disabled`.
- **Brute force**: failed logins (web or Basic) are limited per client IP (10 / 10 min) and
  per username (10 / 10 min) → 429. Pairing redeem: per IP 5 failures/min, globally 60/min;
  pairing codes are unique across tenants (a redeem finds the tenant by its code).
  The client IP is the socket peer, or the first `X-Forwarded-For` entry when
  `SAVESYNC_TRUST_PROXY=1` (behind Caddy/nginx).
- **Registration**: `POST /api/v2/auth/register {username, password, invite?}` allowed per
  `settings.registration` (`invite` needs a valid code; default `closed`).
  `GET /api/v2/auth/config` (no auth) → `{site_name, registration, version}` for the login page.
- **Account API** (any login): `GET /auth/me`, `POST /auth/logout`, `PUT /auth/password
  {old, new}` (logs out other sessions), `POST /auth/dav-password` → `{password}`,
  `PUT /auth/profile {display}`, `DELETE /auth/me {password}` (non-admin; data to trash).
- **Quotas**: an upload that would take the tenant's storage over its quota → 413
  `{"error":"storage quota exceeded"}` (usage cached 60 s, updated after commits); pairing a
  new device beyond `max_devices` → 403.
- `require_basic` of §8 becomes "web login": session or Basic, not a device token.

### 9.2 Admin back office (`/api/v2/admin/*`, role admin)

| Method | Path | Notes |
|---|---|---|
| GET | `/admin/overview` | users, active (7 d), devices, storage, sessions, titledb status, version, uptime |
| GET | `/admin/users` | each: id, username, display, role, disabled, created, last_login, usage bytes, quota, devices, groups, titles, play seconds (30 d) |
| POST | `/admin/users` | `{username, password, role?, quota_mb?}` |
| PUT | `/admin/users/{id}` | `{display?, role?, disabled?, quota_mb?, max_devices?, password?}` (not the last admin's role/disabled) |
| DELETE | `/admin/users/{id}` | `{confirm: "<username>"}`; data moved to `/data/trash/users/<id>-<date>/` (30 days); never self |
| GET/PUT | `/admin/settings` | registration, default quota/devices, site name, titledb regions |
| GET/POST/DELETE | `/admin/invites[/{code}]` | `{uses, days, note}` → 10-char code |
| POST | `/admin/library/refresh` | start a titledb refresh now |
| PUT | `/admin/library/{title}` | manual metadata override `{name?, publisher?, ...}` (wins over everything) |
| GET | `/admin/audit` | admin actions + logins/registrations (`/data/audit.jsonl`, rotated like activity) |

### 9.3 Game library and scraping (global, `/data/library/`)

Metadata is public information, so it is shared by all tenants:
`/data/library/titles.json` = `{<title>: {name, publisher, developer, release (YYYYMMDD),
intro, description, category[], players, icon_url, banner_url, screenshots[], console:
{name, publisher, version, icon (bool), updated}, override:{…}, scraped_at}}`, media cache
`/data/library/media/<title>/<kind>.jpg`.

Sources, merged per field (first non-empty wins): admin override → console report (name in
the console's language, publisher) → titledb regions in order → tenant `titles.json` name.

- **titledb** (github.com/blawar/titledb, `<REGION>.<lang>.json`, keyed by nsuId, each
  entry has `id` = title id): `SAVESYNC_TITLEDB` = comma list of regions (default
  `CN.zh,HK.zh,US.en`; `off` disables), `SAVESYNC_TITLEDB_URL` base URL. A background task
  downloads changed files (conditional GET with ETag) at start and every 24 h into
  `/data/library/titledb/`, then stream-parses them keeping only **wanted** titles (every
  title any tenant has saves, play time or a console report for; base titles only: 16 hex
  ending `000`). New titles trigger a re-parse (no download) at most every 10 min.
  Memory stays small (entries are visited one by one, never the whole file).
- **Console report**: `PUT /api/v2/titles/{t}` gains `publisher`, `version`; new
  `PUT /api/v2/titles/{t}/icon` (Bearer or web, `image/jpeg`, ≤ 256 KiB, JPEG magic) stores
  the NACP icon (256×256) as `media/<t>/console-icon.jpg`; `POST /api/v2/library/missing
  {titles:[…]}` → `{icons:[…]}` = titles without any icon, so consoles upload only what is
  needed.
- **Media**: `GET /media/<title>/<icon|banner|shot-N>` (any login; same-origin `<img>`):
  served from the cache, fetched once from the titledb URL (only hosts named in titledb
  records, `https` only, ≤ 4 MiB, image/*), console icon used for `icon` when titledb has
  none, otherwise an SVG placeholder with the game's initial. Cache headers 7 days.

### 9.4 Play time (per tenant, `playtime/`)

- **Session** = one run of a game by one member: `{device, uid, title, start, end, secs,
  src}` (unix s; `secs` = time actually running, sleep excluded; `src` `"console"` or
  `"manual"`). Stored append-only in `playtime/sessions.jsonl` (loaded into memory per
  tenant), deduplicated by `(device, uid, title, start)`.
- **System totals** = the console's own lifetime statistics (pdm) per member and title:
  `{device, uid, title, playtime_s, launches, first, last, at}` in `playtime/totals.json`
  (last report wins). They cover play before SaveSquirrel was installed.
- A member's time on a game = `max(system total, sum of sessions)`; a game's time =
  the sum over members. Members are mapped to their *current* group at query time, so
  moving a member moves its history too.
- **Device API** (Bearer): `POST /api/v2/playtime/sessions {sessions:[{uid, title, start,
  end, secs}]}` (device = token's device / `X-Device`) → `{accepted, duplicate,
  rejected}`; rules: valid uid/title, `2017-03-01 ≤ start ≤ end ≤ now + 1 day`,
  `0 < secs ≤ end - start + 60`, `secs ≤ 48 h`, ≤ 500 per call.
  `POST /api/v2/playtime/totals {totals:[{uid, title, playtime_s, launches, first, last}]}`.
- **Web API**:
  - `GET /library?tzo=<minutes>` → `{games:[{title, name, publisher, release, icon, banner,
    secs, sessions, launches, first_played, last_played, secs_2w, groups[], members[],
    devices[], saves: {groups, size, last_saved} | null, collections[], hidden}],
    groups, members, devices, collections}`. Every title of the tenant (saves, play time or
    system totals).
  - `GET /library/{title}` → metadata + `per_member:[{device, uid, nickname, group, secs,
    sessions, system_secs, launches, first, last}]`, `recent_sessions` (50), `daily` (last
    90 days, seconds per day in the client's time zone).
  - `GET /playtime/stats?from=&to=&bucket=day|week|month&split=title|group|device|member
    &group=&device=&member=&title=&collection=&tzo=` → `{buckets:[{start, secs,
    parts:{key: secs}}], keys:[{key, label, secs}] (top 8 + "其他"), totals:{secs,
    sessions, games, days}, by_hour[24], by_weekday[7], heatmap:{"YYYY-MM-DD": secs}}`.
    Sessions are split at bucket/day/hour boundaries. `tzo` = the browser's
    `getTimezoneOffset()`.
  - `GET /playtime/sessions?title=&member=&limit=`, `POST /playtime/sessions` (web: a manual
    session `{device?, uid?, member?, title, start, secs}`, `src: manual`),
    `DELETE /playtime/sessions` `{device, uid, title, start}`.
  - **Collections** (Steam-style categories): `collections.json` `[{id, name, titles[]}]` +
    `hidden[]`; `GET/POST /collections`, `PUT/DELETE /collections/{id}` (`{name?, titles?}`),
    `PUT /library/{title}/hidden {hidden}`.
  - **Console names**: each `POST /playtime/totals` entry may carry `name` (the NACP name the
    sysmodule reads for every installed title, hourly); it goes to the shared library as the
    console name, so homebrew forwarders and titles without saves get a name too.
  - **Own names**: `collections.json` also keeps `names{title: name}`, the user's own name for a
    title (homebrew titledb doesn't know). `PUT /library/{title}/name {name}` (empty = reset).
    It wins over admin overrides, titledb and console names everywhere in that account: library,
    game page (`custom_name`, `default_name`), stats labels, `GET /saves` `title_name`.

### 9.5 Console side

- **Sessions**: the sysmodule's 100 ms loop already sees the application start and exit.
  At start it records the title, the launch user (`accountGetLastOpenedUser`, re-read
  after 5 s and 60 s because the user picker may come after the process starts) and the wall
  clock; every loop adds `min(wall-clock delta, 5 s)` to `secs`, so time asleep is not
  counted. It hands `{uid, title, start, end, secs}` to the core
  (`ss_command("play_begin …" / "play_tick" / "play_end")`): the core checkpoints the open
  session to `playing.json` every 60 s (a crash or power loss keeps the time up to the last
  checkpoint; the next boot closes it), queues closed sessions in `playtime.jsonl` and
  uploads the queue (idle pass, after exit, ≤ 500 per call; dropped after a 4xx other than
  401/404/405/408/429, kept on network errors and on an older server without the endpoint).
  Sessions shorter than 10 s are ignored.
- **System totals**: at most once an hour at idle, the shell reads
  `pdmqryQueryPlayStatisticsByApplicationIdAndUserAccountId` for every local user × every
  installed application (`nsListApplicationRecord`), launches > 0 only, playtime ns → s;
  the core uploads them when the set changed (hash in state). Needs `pdm:qry` in perms.
- **Icons**: when the shell reads `NsApplicationControlData` for a name it writes the icon
  JPEG to `icons/<title>.jpg` once. The core, at idle, asks `/library/missing` about icons
  it has not uploaded yet and uploads them (`icons_done` list in state).
- The overlay shows no play time (it is a web feature); its server field takes host names (§7).
- **`pair_code` in config.ini**: an alternative to typing in the overlay. The web UI's 添加
  Switch offers a `config.ini` with `server=<console URL>` and `pair_code=<code>`; the core
  pairs at its next refresh (the shell calls `ss_refresh` every 30 s while unconfigured and
  `config.pair_code_pending` is set), then rewrites config.ini without the code. A rejected code
  is dropped; a network error keeps it.
- Consoles reach the server over http, or https through the system `ssl` service (`ssh_tls_*` in
  host.c, blocking I/O with socket timeouts; port 443 in the overlay selects it). Host builds have no
  TLS. `SAVESYNC_CONSOLE_URL` is the address shown to them (plain http or https).

### 9.6 Web UI

- **Login / register page** (site name, registration per settings, invite field).
- Sections: 概览 · **游戏库** · **统计** · 存档 · 互通组 · 设备 · 连接 · 账号 · (管理, admins only).
- **游戏库**: Steam-like grid of game cards (icon/banner, name, total time, last played);
  toolbar: search, sort (最近游玩 / 游玩时长 / 名称 / 发售日期), **分组** (不分组 / 收藏夹 /
  互通组 / 设备 / 玩家 / 最近游玩), show hidden. Group headers show count and total time.
  Game page: banner hero, icon, name, publisher, release, intro/description, screenshots;
  stats (total, last two weeks, sessions, first/last played); daily bar chart (90 days);
  per-player table; recent sessions (delete, add manual); collections chips; link to its
  saves (存档 section, game drawer).
- **统计**: range (7 天 / 30 天 / 90 天 / 1 年 / 全部), bucket (日/周/月), split (游戏 / 互通组
  / 设备 / 玩家), filters (组/设备/玩家/收藏夹); KPI tiles (总时长, 日均, 游玩天数, 游戏数,
  次数); stacked bar chart over time; top games horizontal bars; donut of the split;
  calendar heatmap (last 365 days); hour-of-day and weekday bars. Hand-written SVG (no
  library, no CDN), hover tooltips, light/dark.
- **账号**: display name, change password, WebDAV password, delete account.
- **管理**: 概况, 用户 (table, create, edit quota/role/disable/reset password, delete),
  邀请码, 设置 (registration, defaults, site name, titledb regions), 游戏库 (titledb status,
  refresh, manual override), 审计日志.
- Security headers on every page: CSP `default-src 'self'; img-src 'self' data:`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`, `X-Frame-Options: DENY`.

### 9.7 Acceptance

- All existing server tests pass, rewritten only where auth changed (Basic → login).
- Accounts: migration moves legacy data and keeps master token, legacy device tokens,
  env Basic working; register per mode (closed/open/invite, invite uses); login/logout,
  cookie + CSRF header rule, wrong password 401, rate limit 429; two tenants are fully
  isolated (saves, groups, devices, DAV, NX2Apple, play time, pairing codes); new device
  token carries the tenant; disabled user → 401 everywhere; quota 413; admin endpoints 403
  for users; last admin protected; user delete moves data to trash.
- Library: titledb parse from a fixture keeps only wanted base titles and merges regions in
  order; console name/icon override; `/library/missing`; media placeholder; admin override.
- Play time: session validation and dedup; totals last-wins; `max(system, sessions)`;
  stats bucketing across midnight with `tzo`, split keys + "其他", heatmap, hour/weekday;
  member moved → history follows; collections CRUD; hidden.
- Core: play session begin/tick/end → queued, checkpoint recovery after "crash", upload
  and retry rules, totals dedup by hash, icon upload only for missing; selftest scenario
  against a real server.
