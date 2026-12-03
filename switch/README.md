# SaveSquirrel for Switch

`sysmodule/` is the C shell (libnx) around the Rust core (`../core`, linked as `libsavesync_core.a`);
`overlay/` is the Ultrahand overlay (C++, built on the vendored libultrahand v2.5.4, `overlay/lib/libultrahand`, see its `VENDORED.md`). Design: `../DESIGN.md` sections 4 and 6.

## Build

Needs Docker and the `nxzoo-build` image (devkitPro + libnx + nightly Rust).

```
./build.sh
```

Steps: core staticlib for `aarch64-nintendo-switch-freestanding` (Rust target dir in the docker
volume `savesquirrel-target`, copied to `build/libsavesync_core.a`), sysmodule (`sysmodule/Makefile`, `-Wall -Wextra`,
npdm from `sysmodule/perms.json`), overlay (if `overlay/Makefile` exists; links libcurl/mbedtls/minizip from portlibs like Ultrahand's own overlays, ~0.7 MB `.ovl`, no heap settings of its own: nx-ovlloader grants the heap, 6 MB on HOS 23), then the install tree `out/`:

```
out/atmosphere/contents/420000000000535A/exefs.nsp
out/atmosphere/contents/420000000000535A/flags/boot2.flag
out/atmosphere/contents/420000000000535A/toolbox.json
out/switch/.overlays/SaveSquirrel.ovl
out/config/SaveSquirrel/config.ini.example
```

## Install

1. Copy the contents of `out/` to the SD card root.
2. Reboot (boot2 starts the sysmodule; it runs unconfigured, with no popups, until paired).
3. Ultrahand -> SaveSquirrel -> 设置 -> enter the server IP and the pairing code shown in the server web UI ("设备" -> "添加 Switch").

`config.ini` is optional and written by the core when you pair or change settings in the overlay; you can
still copy `config/SaveSquirrel/config.ini.example` to `sdmc:/config/SaveSquirrel/config.ini` and edit it by hand.
The shell passes the console name (`setsysGetDeviceNickname`) to the core at boot (`device_default`) and reads
`configured` from `ss_status` on every idle tick (5 s polling while unconfigured). The idle pass runs at boot
(retried every 60 s for ~15 min while offline), 10 s after each wake from sleep and on overlay sync/pair/config, never periodically (periodic passes
kept the console from reaching sleep from the HOME menu). Console play totals: 2 min after boot and after each game.
Sleep recorder (`pwr.c`): a psc:m power-state module (id 0x73, depends on fs) on its own thread acknowledges every
request at once and logs each transition after the fact (`sleep: ReadyAwaken ...`, `ReadySleepCritical`, `Awake`). The
main loop does nothing while the console is not in full awake, and a wake from real sleep (ReadySleep or deeper, then
Awake) triggers the wake idle pass. `ReadyAwaken` followed by `Awake` with nothing in between = the screen went off but
the console never slept. Battery (psm) is logged at boot, every 10 min while awake, when the screen goes off and when the
console is back in full awake (`battery: 64% (raw 63.82%), -1234 mW, charger 0, woke from sleep`; mW is the MAX17050
fuel gauge's average power over I2C, negative = discharging); the log clock is re-read from the time service on every
return to full awake. While the screen is off but the console is not asleep (normally ~15 s, seen lasting 38-157 min at
~9%/h), every 2 min it logs `battery: ..., half-awake N min` and `half-awake: radio 1, net type 1 status 4 strength 3,
cpu 2/1/0/35%, no app, 74 procs; new: <program ids>`: cpu is each core's busy share since the previous line
(cores 0-2 run the application, core 3 the system and sysmodules), and "new" lists processes that did not exist when
the screen went off. While awake, each 10-min battery line is followed by `awake: since the last battery line, cpu ...`.
Keys:

| key | default | meaning |
|---|---|---|
| `server` | | `http://<nas>:8080` |
| `token` | | device bearer token (`SAVESYNC_TOKEN` of the server) |
| `device` | | label of this console (`X-Device`) |
| `idle_interval` | 300 | ignored: idle passes run at boot and after each wake, not periodically (kept for older configs and the core's `config` command) |
| `relaunch` | 1 | relaunch the game after an update at launch; only works on fw <= 17.0.1 (on 18.0.0+ an info popup asks you to reopen it; the overlay shows 不支持 and the item is not togglable) |
| `enabled` | 1 | global switch |
| `max_mb` | 512 | size cap per save zip |

Log: `sdmc:/config/SaveSquirrel/log.txt`. Overlay commands: `sdmc:/config/SaveSquirrel/cmd/*.cmd` (polled every second, deleted after reading).

## Source layout (`sysmodule/source`)

| file | role |
|---|---|
| `main.c` | libnx init (6 MB inner heap, services with retry), 100 ms loop: app pid poll, 1 s command poll, idle |
| `sync.c` | launch / exit / idle / command flows, button ids (`update`, `keep_local`, `upload`, `force_upload`, `always_upload`, `skip`, `ok`) |
| `saves.c` | save enumeration, extra data and the 86-byte JKSV meta, users, NACP titles, mount `svsync:`, `save_json` |
| `popup.c` | vi layer + framebuffer, fonts, wrapping, buttons, input blocking |
| `proc.c` | pm terminate / wait / relaunch |
| `json.c` | tiny JSON reader and builder |
| `../../core/host/host.c` | the core's POSIX host ABI (compiled into the sysmodule) |

`vendor/stb_truetype.h` is public domain (stb). The popup's vi/hidsys sequence follows libtesla (GPL-2.0), written independently.

## Behaviour notes

- A save is mounted only when no application process exists (`saves_mount` checks `pmdmntGetApplicationProcessId`).
- Launch uses the scan cache (no mount). Scans: boot/idle pass, and after every application exit (all saves, in case JKSV ran as the application).
- Exited titles are queued until their exit check has run: if another game starts within the 1 s wait (or during processing), the check (which also releases the lease) runs on the next idle tick with no application running.
- Popup failure (no font, layer error, ...) returns the prompt's default button.
- Only save index 0 of each account save is handled.
- Users with `accountGetLastOpenedUser` having a save for the title are the only candidate at launch; otherwise every user with a save for that title is checked.
- At idle, saves with status `pending_upload` and upload policy `always` are uploaded (no popup).

## HOS 18+ / 23 notes

- Auto relaunch (`nsdevLaunchApplicationForDevelop`) is unsupported on 18.0.0+: after an update the popup says "已更新，请重新打开游戏" and you reopen the game yourself. The overlay 设置 page shows "游戏更新后自动重开: 不支持" there.
- Input blocking: the popup also blocks input to the systemWeb applet (`0x0100000000001042`, the eShop slot on newer firmware), ported from libultrahand v2.5.4 (`libtesla/source/tesla.cpp`, `hlp::requestForeground`), so button presses do not leak to it. Untested on hardware.
- The overlay uses libultrahand, which carries the newer-firmware fixes of Ultrahand v2.5.4 / nx-ovlloader v2.0.3 (libnx 4.12.0-1).

## Not verifiable without hardware

Not tested on hardware. Everything below (and the overlay on libultrahand, HOS 23 behaviour) was only compiled, never run: the vi layer / framebuffer / hidsys input blocking, fonts and glyph fallback,
pm terminate and relaunch, save mounting, extra data layout, npdm acceptance by Atmosphere (kernel caps, syscall list, handle table),
service init order at boot2, the sockets config, `nsdevLaunchApplicationForDevelop` on current firmware.

## Hardware test checklist

1. Boot: `log.txt` shows "core opened", "register users: ok", "scanned N save(s)". Ultrahand lists SaveSquirrel (toolbox.json).
2. Launch prompt: upload a newer revision from another console, start the game: popup appears over the game, text readable (Latin + CJK), countdown on the default button.
3. Choose update: game closes, save is replaced, game relaunches. With `relaunch=0` or relaunch failure: "已更新，请重新打开游戏" popup.
4. Choose keep local: nothing changes, status becomes local/keep.
5. Exit prompt: change the save, quit the game; ~1 s later "上传存档到云端？" appears; upload / skip (stays pending_upload, asked again next exit) / always.
6. Exit conflict (server moved meanwhile): overwrite / skip.
7. Input blocking: while the popup is up, the game and HOME menu receive no input; after any exit path (A, B, timeout) input works again. Press HOME while the popup is up.
8. Timeout: leave it 30 s; default button used (launch: no download; exit: no upload).
9. No mount while a game runs: send `sync` / `upload` / `restore` overlay commands during a game; log shows them queued, executed after the game closes.
10. JKSV-run-as-application case: start JKSV (title takeover) and restore a save of another game; on exit, that game's save is rescanned (log "scanned"). Check that launching JKSV does not produce a bogus update prompt for the title it took over.
11. Offline server: boot and launch with no network; no popups, nothing touched, status `offline`.
12. Docked / handheld: popup size and position, both modes.
