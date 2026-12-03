#!/usr/bin/env python3
"""Fills a SaveSquirrel server with demo data for screenshots: two consoles, two players, a month
of play sessions on six games and a few uploaded saves.

    tools/demo_seed.py --server http://127.0.0.1:18081 --token <SAVESYNC_TOKEN>

Needs the CLI (cargo build --release in cli/) for the save uploads. Uses the master token, so run it
only against a throwaway server.
"""
import argparse, json, os, random, subprocess, tempfile, time, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--server", required=True)
ap.add_argument("--token", required=True)
ap.add_argument("--cli", default=os.path.join(os.path.dirname(__file__), "..", "cli", "target", "release", "savesync-cli"))
a = ap.parse_args()

GAMES = [  # title id, Chinese name, publisher, typical session minutes
    ("0100f2c0115b6000", "塞尔达传说 王国之泪", "Nintendo", 70),
    ("01006f8002326000", "集合啦！动物森友会", "Nintendo", 35),
    ("0100152000022000", "马力欧卡丁车8 豪华版", "Nintendo", 25),
    ("0100c2500fc20000", "斯普拉遁3", "Nintendo", 40),
    ("0100a3d008c5c000", "宝可梦 朱", "The Pokémon Company", 55),
    ("010049900f546000", "超级马力欧 3D 收藏辑", "Nintendo", 30),
]
CONSOLES = [("Switch-OLED", [("6c1e9a0b2f4d4e8a9b7c5d3e1f0a2b4c", "小明"), ("2a7f3c9e1b5d4f6a8c0e2b4d6f8a1c3e", "小红")]),
            ("Switch-Lite", [("6c1e9a0b2f4d4e8a9b7c5d3e1f0a2b4c", "小明")])]


def call(method, path, body=None, device=None):
    req = urllib.request.Request(a.server.rstrip("/") + path, method=method,
                                 data=json.dumps(body).encode() if body is not None else None)
    req.add_header("Authorization", "Bearer " + a.token)
    req.add_header("Content-Type", "application/json")
    if device:
        req.add_header("X-Device", device)
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read() or b"{}")


random.seed(7)
now = int(time.time())
for device, users in CONSOLES:
    call("POST", "/api/v2/devices/register", {"device": device, "users": [{"uid": u, "nickname": n} for u, n in users]}, device)
    for tid, name, pub, _ in GAMES:
        call("PUT", "/api/v2/titles/" + tid, {"name": name, "publisher": pub, "version": "1.0.0"}, device)
    sessions = []
    for day in range(30, -1, -1):
        for uid, _ in users:
            if random.random() < (0.35 if device == "Switch-Lite" else 0.7):
                for _ in range(random.randint(1, 2)):
                    tid, _, _, mins = random.choice(GAMES[:4] if uid.startswith("2a") else GAMES)
                    start = now - day * 86400 - random.randint(1, 10) * 3600 - random.randint(0, 3000)
                    secs = int(mins * 60 * random.uniform(0.4, 1.6))
                    sessions.append({"uid": uid, "title": tid, "start": start, "end": start + secs, "secs": secs})
    r = call("POST", "/api/v2/playtime/sessions", {"sessions": sessions}, device)
    print(device, "sessions", r)

# Saves: folder saves uploaded through the real sync core.
if os.path.exists(a.cli):
    for device, users in CONSOLES[:1]:
        work = tempfile.mkdtemp(prefix="demo-work-")
        saves = tempfile.mkdtemp(prefix="demo-saves-")
        open(os.path.join(work, "config.ini"), "w").write(f"server={a.server}\ntoken={a.token}\ndevice={device}\n")
        for uid, nick in users:
            for tid, name, _, _ in GAMES[:4]:
                d = os.path.join(saves, uid, tid.upper())
                os.makedirs(d, exist_ok=True)
                with open(os.path.join(d, "progress.dat"), "wb") as f:
                    f.write(os.urandom(random.randint(40_000, 900_000)))
                env = dict(os.environ, SAVESYNC_WORK=work, SAVESYNC_SAVES=saves)
                subprocess.run([a.cli, "--nickname", nick, "--name", name, "--choice", "upload", "exit", uid, tid.upper()],
                               env=env, capture_output=True, check=False)
        print(device, "saves uploaded")
else:
    print("no CLI at", a.cli, "(saves skipped)")
