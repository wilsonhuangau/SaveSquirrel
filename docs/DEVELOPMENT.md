# SaveSquirrel — development notes

> 面向开发者的技术文档（英文）。用户说明见 [README](../README.md)。

Self-hosted cloud saves for Switch consoles (Atmosphère): the NAS keeps every revision,
several consoles share saves, and JKSV can read and write the same saves over WebDAV.
One server can host many people: accounts with their own consoles and saves, an admin back
office, and a Steam-like game library (scraped names, icons, banners, descriptions) with play
time per game, charts, and grouping by collection, sync group, console or player.
Design: [DESIGN.md](../DESIGN.md). Switch build, install and hardware checklist:
[switch/README.md](../switch/README.md).

## Parts

| Part | Where | Language |
|---|---|---|
| Server: accounts, sync API, JKSV WebDAV view, game library, play time, web UI | `server/` | Rust (axum) |
| Sync core: decisions, zip/JKSV meta, HTTP, state | `core/` | Rust (no_std on Switch) |
| Desktop CLI + end-to-end selftest | `cli/` | Rust |
| Sysmodule: launch/exit prompts, popup | `switch/sysmodule/` | C (thin libnx shell) |
| Ultrahand overlay | `switch/overlay/` | C++ (libtesla) |

## Server (local Docker or NAS)

```bash
cp .env.example .env        # set SAVESYNC_USER / SAVESYNC_PASS (the first admin)
docker compose up -d --build
tools/smoke.sh              # end-to-end check, should print "failed 0"
```

Open `http://<host>:8080/` and log in with SAVESYNC_USER / SAVESYNC_PASS. The admin can create
accounts or open registration (管理 → 设置: 关闭 / 仅邀请 / 开放) and set storage quotas and
device limits. **Upgrading from a single-user server**: the first start moves the existing data
(`profiles.json`, `saves/`, `devices.json`, …) into `users/<admin id>/`; consoles, JKSV and
NX2Apple keep working with their old credentials (back up the data folder first anyway).

### Public server

- Put the web UI behind a TLS reverse proxy and set `SAVESYNC_PUBLIC_URL=https://saves.example.com`
  and `SAVESYNC_TRUST_PROXY=1` (client IPs for the login rate limit, Secure cookies). Caddy:
  `saves.example.com { reverse_proxy savesync:8080 }`.
- **Consoles can use https** (experimental): `core/host/host.c` wraps the system `ssl` service
  (libnx `ssl.h`: system CA store, host name and date checks), so an `https://host[:port]` server
  works with a normal proxy certificate such as Let's Encrypt; set
  `SAVESYNC_CONSOLE_URL=https://saves.example.com`. The console clock must be right (the date
  check fails otherwise) and the proxy must allow request bodies as large as `SAVESYNC_MAX_MB`.
  In the overlay keyboard, port `443` means https. Host builds (CLI, tests) have no TLS: http only.
- **Or plain HTTP**: give consoles a plain-http address, e.g. the container port published
  directly or a second `http://` site in the proxy, and set
  `SAVESYNC_CONSOLE_URL=http://saves.example.com:8080`; the web UI shows it in 添加 Switch.
  The device token travels unencrypted on that path, so prefer a VPN or LAN for consoles where
  you can; a stolen token only reaches that account and can be revoked in 设备.
- In the overlay, 设置 → 服务器 → 键盘输入 takes a host name or an IP (optional `:port`);
  数字输入 is the quick IP editor. Alternatively 添加 Switch → 下载 config.ini (`server=` +
  one-time `pair_code=`): copy it to `sdmc:/config/SaveSquirrel/config.ini` and reboot, the
  console pairs itself when it is online.
- JKSV / NX2Apple log in with the username and the **WebDAV password** (账号 → WebDAV 密码).
- Game metadata comes from [titledb](https://github.com/blawar/titledb) (`SAVESYNC_TITLEDB`,
  regions in priority order, about 150 MB downloaded once a day) plus names and icons the
  consoles report; images are cached under `data/library/`.

On the NAS (e.g. fnOS): copy the repo (or just `server/`, `docker-compose.yml`, `.env`),
set `SAVESYNC_DATA_DIR` in `.env` to a NAS share path (the container runs as uid 1000;
make that folder writable for it, or add `user: "<uid>:<gid>"` to the compose service),
then `docker compose up -d --build`. Web UI: `http://<nas>:8080/` (login SAVESYNC_USER/PASS).

JKSV: `sdmc:/config/JKSV/webdav.json` =
`{"origin":"http://<nas>:8080","basepath":"dav","username":"<username>","password":"<WebDAV password>"}`
(连接 page has it ready to copy).
Turning on JKSV's "use title IDs" option gives the most reliable folder matching.

NX2Apple (nxnative on Mac/iPhone): pick one sync group as the NX2Apple group (web UI, or
`PUT /api/v2/nx2apple {"group":"<id>"}` with the web login) and use
`http://<nas>:8080/nx2apple/` (same login as the web UI) as the cloud-save WebDAV folder.
It shows `<TITLE ID>/save.dmsync` for every game of that group, generated from the newest
revision, and a `save.dmsync` that NX2Apple uploads becomes the group's new head (device
`NX2Apple`; uploads within 15 minutes of an earlier NX2Apple one replace it instead of
piling up revisions). While a console holds the lease the upload is refused (423) and
NX2Apple retries later. The folder is 404 while no group is selected.

## Play time

The sysmodule records every game session (start, end, time running with sleep excluded, launch
user) and uploads it at idle and after each game; sessions survive a crash or power loss
(checkpoint every minute) and wait in a queue while offline. Once an hour it also sends the
console's own lifetime statistics (pdm), so games played before SaveSquirrel was installed show
their full time. The web UI (游戏库, 统计) shows per-game totals, the last two weeks, daily /
weekly / monthly charts split by game, group, console or player, a year heatmap, time of day and
weekday, and lets you add or delete sessions by hand.

## Switch

```bash
switch/build.sh             # Docker image nxzoo-build; output in switch/out/
```
Copy `switch/out/*` to the SD card root and reboot. Then pair on the console: web UI →
设备 → 添加 Switch shows a 6-digit code; in Ultrahand → SaveSquirrel → 设置, enter the server
(键盘输入: host name or IP with port; 数字输入: IP editor) and the code. No config.ini editing needed (the core writes it; a per-device token
is stored, and the device can be revoked from the web UI).

## Tests

```bash
(cd server && cargo test)                    # 109
(cd core && cargo test) && (cd cli && cargo test)
tools/smoke.sh                               # curl end-to-end smoke test of the v2 API + WebDAV view
tools/selftest.sh                            # cli selftest (savesync-cli selftest <url> <token>)
tools/hosttest.sh                            # sysmodule C shell + real core on macOS under Switch limits (stack/heap from perms.json/main.c); see switch/sysmodule/hosttest/
HT_BAD_PAIR=1 tools/hosttest.sh   # also tries a wrong pairing code once (server allows 5 failed pairings/min, so off by default)
g++ -std=c++17 switch/overlay/test/test_model.cpp -o /tmp/t && (cd switch/overlay && /tmp/t test)
tools/overlay_hosttest.sh [scenarios|fuzz|all] [seed] [frames]   # real overlay main.cpp on macOS under ASan+UBSan against a mock of libultrahand (focus/ownership/lifecycle); scripted scenarios + seeded fuzz; see switch/overlay/hosttest/
```

smoke.sh, selftest.sh and hosttest.sh start a throwaway native server (`tools/testserver.sh`: fresh temp data dir, free
port, random credentials, removed on exit), so they never touch `./data` or the docker server. To test an existing
deployment instead, set `SAVESYNC_TEST_URL=http://host:8080` plus `SAVESYNC_TOKEN`, `SAVESYNC_USER` and `SAVESYNC_PASS`
(the tests then write test devices, groups and saves there).

## Online update and crash reports (overlay)

`switch/overlay/source/nxzoo_ovl.hpp`: 设置 → 更新与反馈 checks `releases/latest`, downloads `exefs.nsp` and
`SaveSquirrel.ovl`, verifies each against the asset's SHA-256 digest and replaces the installed files (reboot
for the sysmodule). New Atmosphère crash reports of program `420000000000535A` can be sent to the NX Zoo crash
relay; hex dump rows are dropped first. TLS uses the bundled Mozilla CA list (`cacert_pem.hpp`, written to
`/config/SaveSquirrel/cacert.pem` because portlibs curl 7.69 has no CAINFO_BLOB). Host tests leave this out
(`SS_HOSTTEST`).

`tools/demo_seed.py --server <url> --token <master token>` fills a throwaway server with demo consoles, play
sessions and saves (used for the screenshots).

## Release

`nx-zoo/tools/release.sh SaveSquirrel [--publish]`: `switch/build.sh`, then `SaveSquirrel-switch.zip` (SD card
layout), `SaveSquirrel.ovl`, `exefs.nsp` and the symbols; the version is `APP_VERSION` in `switch/overlay/Makefile`.
