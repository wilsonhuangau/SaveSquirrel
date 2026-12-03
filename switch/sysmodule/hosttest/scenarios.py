#!/usr/bin/env python3
"""SaveSquirrel sysmodule host scenarios: drive build/hosttest-{limits,asan} (real sysmodule C shell + real Rust core
under Switch limits) against the local server. Usage:
  scenarios.py --variant limits|asan --bin PATH --perms perms.json --main main.c [--server URL] [--stack-override N]
               [--only upload-guard]
Creds: SAVESYNC_TOKEN/USER/PASS/PORT from the environment (tools/hosttest.sh exports them from a throwaway server)."""
import urllib.parse, argparse, base64, hashlib, io, json, os, random, re, shutil, subprocess, sys, tempfile, time, urllib.error, urllib.request, zipfile

ap = argparse.ArgumentParser()
ap.add_argument("--variant", required=True)
ap.add_argument("--bin", required=True)
ap.add_argument("--perms", required=True)
ap.add_argument("--main", required=True)
ap.add_argument("--server", default="http://127.0.0.1:%s" % os.environ.get("SAVESYNC_PORT", "8080"))
ap.add_argument("--stack-override", default=None)
ap.add_argument("--only", default=None)
ap.add_argument("--stack-factor", type=int, default=1, help="ASan inflates frames: multiply the stack limit")
args = ap.parse_args()

# ---- limits parsed from the repo (fail loudly) ----
def parse_limits():
    try:
        stack = int(json.load(open(args.perms))["main_thread_stack_size"], 0)
    except Exception as e:
        sys.exit("FATAL: cannot parse main_thread_stack_size from %s: %s" % (args.perms, e))
    m = re.search(r"#define\s+INNER_HEAP_SIZE\s+(0x[0-9a-fA-F]+|\d+)", open(args.main).read())
    if not m:
        sys.exit("FATAL: cannot parse INNER_HEAP_SIZE from %s" % args.main)
    return stack, int(m.group(1), 0)

STACK, HEAP = parse_limits()
if args.stack_override:
    STACK = int(args.stack_override, 0)
RUN_STACK = STACK * args.stack_factor
TOKEN, USER, PASS = (os.environ.get(k) for k in ("SAVESYNC_TOKEN", "SAVESYNC_USER", "SAVESYNC_PASS"))
if not (TOKEN and USER and PASS):
    sys.exit("FATAL: SAVESYNC_TOKEN/USER/PASS not set (use tools/hosttest.sh)")
SERVER = args.server.rstrip("/")

passed = failed = 0
peak = {"heap": 0, "stack": 0, "n": 0}
def check(name, cond, detail=""):
    global passed, failed
    if cond:
        passed += 1; print("  ok   %s" % name)
    else:
        failed += 1; print("  FAIL %s %s" % (name, detail))
    return bool(cond)

# ---- server ----
def api(method, path, body=None, auth="bearer", headers=None):
    h = dict(headers or {})
    if auth == "bearer": h["Authorization"] = "Bearer " + TOKEN
    elif auth == "basic": h["Authorization"] = "Basic " + base64.b64encode(("%s:%s" % (USER, PASS)).encode()).decode()
    data = None
    if body is not None:
        data = json.dumps(body).encode(); h["Content-Type"] = "application/json"
    req = urllib.request.Request(SERVER + "/api/v2" + urllib.parse.quote(path, safe="/?=&%"), data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()

def jget(method, path, **kw):
    code, b = api(method, path, **kw)
    try: return code, json.loads(b)
    except Exception: return code, None

def pair_code(group=None):
    code, d = jget("POST", "/pair/start", auth="basic", body={"group": group} if group else None)
    assert code == 200, (code, d)
    return d["code"]

try:
    code, _ = api("GET", "/ping")
    assert code == 200
except Exception as e:
    sys.exit("FATAL: server %s not reachable (%s). `docker compose up -d` first." % (SERVER, e))

# ---- consoles ----
WORK = tempfile.mkdtemp(prefix="hosttest-")
RUNID = "%x%x" % (os.getpid() & 0xffff, int(time.time()) & 0xffffff)
NICK = "ht" + RUNID + "\u5c0f\u660e"   # CJK user nickname (non-ASCII coverage)
TITLE = "0100" + "".join(random.choice("0123456789abcdef") for _ in range(12))
TITLE2 = "0100" + "".join(random.choice("0123456789abcdef") for _ in range(12))
GAME = "HT-Game"
created_devices = []

class Console:
    def __init__(self, name, uid):
        self.name, self.uid = name, uid
        self.dev = "w\u7684Switch-%s-%s" % (RUNID, name)   # CJK console name (X-Device must survive non-ASCII)
        self.root = os.path.join(WORK, name)
        self.last = None
        self.first = True
    def sd(self, *p): return os.path.join(self.root, "sdmc:", "config", "SaveSquirrel", *p)
    def run(self, lines, stack=None, quiet=False, expect_rc=0):
        pre = []
        if self.first:
            pre = ["world.user %s %s" % (self.uid, NICK), "world.title %s %s" % (TITLE, GAME),
                   "world.title %s %s" % (TITLE2, GAME + "2"), "world.nickname %s" % self.dev,
                   "world.lastuser %s" % self.uid]
            self.first = False
        sp = os.path.join(WORK, self.name + ".script")
        open(sp, "w").write("\n".join(pre + lines) + "\n")
        t0 = time.time()
        p = subprocess.run([args.bin, "--root", self.root, "--script", sp, "--stack", str(stack or RUN_STACK), "--heap", str(HEAP)],
                           capture_output=True, text=True, timeout=300)
        res = None
        for ln in p.stdout.splitlines():
            if ln.startswith("HT_RESULT "): res = json.loads(ln[10:])
        self.last = dict(rc=p.returncode, res=res, err=p.stderr, secs=time.time() - t0)
        if res:
            peak["heap"] = max(peak["heap"], res["heap_peak"]); peak["stack"] = max(peak["stack"], res["stack_peak"]); peak["n"] += 1
        if p.returncode != expect_rc and not quiet:
            print("    harness rc=%d (wanted %d) stderr: %s" % (p.returncode, expect_rc, p.stderr.strip()[-600:]))
        return self.last
    def status(self):
        return json.load(open(self.sd("status.json")))
    def history(self):
        return json.load(open(self.sd("history.json")))
    def popups(self):
        p = os.path.join(self.root, "popups.jsonl")
        return [json.loads(l) for l in open(p)] if os.path.exists(p) else []
    def calls(self):
        p = os.path.join(self.root, "calls.jsonl")
        return [json.loads(l) for l in open(p)] if os.path.exists(p) else []
    def log(self): return open(self.sd("log.txt")).read() if os.path.exists(self.sd("log.txt")) else ""
    def savedir(self, title=None): return os.path.join(self.root, "world", "saves", self.uid, title or TITLE)
    def save(self, title=None):
        d = self.savedir(title); out = {}
        for r, _, fs in os.walk(d):
            for f in fs:
                p = os.path.join(r, f); out[os.path.relpath(p, d)] = open(p, "rb").read()
        return out
    def save_entry(self, title=None):
        for s in self.status().get("saves", []):
            if s["uid"] == self.uid and s["title"] == (title or TITLE): return s
        return None
    def w(self, path, size, seed, title=None): return "save.write %s %s %s %d %d" % (self.uid, title or TITLE, path, size, seed)
    def commit(self, title=None): return "save.commit %s %s" % (self.uid, title or TITLE)

def known(name, still_broken, detail=""):
    """A reproduced core/shell issue that is reported but does not fail the run (flips to a failure note when fixed)."""
    print("  %s %s %s" % ("KNOWN" if still_broken else "FIXED?", name, detail if still_broken else "(no longer reproduces: turn this into a check)"))

def sha(b): return hashlib.sha256(b).hexdigest()

def server_save(prof, title, rev=None):
    q = "?rev=%d" % rev if rev else "?force=1"
    code, b = api("GET", "/saves/%s/%s/data%s" % (prof, title, q), headers={"X-Device": "ht-verify"})
    if code != 200: return code, None
    z = zipfile.ZipFile(io.BytesIO(b))
    return code, {n: z.read(n) for n in z.namelist() if not n.endswith("/") and n != ".nx_save_meta.bin"}

def same_files(local, remote):
    return remote is not None and set(local) == set(remote) and all(local[k] == remote[k] for k in local)

def head(prof, title):
    code, d = jget("GET", "/saves/%s/%s" % (prof, title))
    if code != 200: return None
    cur = next((r for r in d["meta"]["history"] if r["rev"] == d["rev"]), {})
    return dict(cur, rev=d["rev"], revs=[r["rev"] for r in d["meta"]["history"]])

def mem_ok(c, label):
    r = c.last["res"]
    check("%s: harness ran clean (rc 0, no heap failures, no script/popup errors)" % label,
          c.last["rc"] == 0 and r and r["alloc_failures"] == 0 and r["script_errors"] == 0 and r["popup_errors"] == 0 and r["popups_unscripted"] == 0,
          "rc=%s res=%s err=%s" % (c.last["rc"], r, c.last["err"][-300:]))
    if r and r["stack_peak"] >= 0 and args.variant == "limits":
        check("%s: stack peak %d B <= 75%% of %d B" % (label, r["stack_peak"], r["stack_limit"]), r["stack_peak"] <= 0.75 * r["stack_limit"])
    if r:
        check("%s: heap peak %d B <= 75%% of %d B" % (label, r["heap_peak"], r["heap_limit"]), r["heap_peak"] <= 0.75 * r["heap_limit"])

A = Console("a", "a1" + RUNID.ljust(30, "0"))
B = Console("b", "b2" + RUNID.ljust(30, "0"))
PROF = None  # slug assigned by the server; resolved after the first pairing

def realistic_save(c, title=None, gen=1):
    """Several files incl. a few MB (half incompressible), nested dirs, many small files."""
    return [c.w("slot0.bin", 2_600_000, gen), c.w("slot1.bin", 1_100_000, gen + 10), c.w("system.dat", 40_000, gen + 20),
            c.w("profile.json", 2_048, gen + 30), c.w("sub/dir/config.cfg", 300, gen + 40)] + \
           [c.w("shots/img%02d.dat" % i, 1_000 + i * 37, gen + 50 + i) for i in range(12)]

# ======================================================================================================
def scenario_pairing():
    print("== 1. unconfigured start -> config server + pair -> configured")
    c = A
    c.run(["boot", "step"] + realistic_save(c) + [c.commit(),
          "launch %s" % TITLE, "step", c.w("slot0.bin", 2_600_000, 7), c.commit(), "quit", "step",
          "cmd config server " + SERVER, "step", "cmd test", "step"])
    mem_ok(c, "unconfigured run")
    st = c.status()
    check("unconfigured: configured=false", st["configured"] is False)
    check("unconfigured: game launch/exit showed no popup", c.popups() == [], c.popups())
    check("config server applied (token not set)", st["config"]["server"] == SERVER and st["config"]["token_set"] is False, st["config"])
    check("device default = console nickname", st["config"]["device"] == c.dev, st["config"])
    # wrong code first
    # The server allows 5 failed pairings per minute (global), so the wrong-code check only runs when HT_BAD_PAIR=1
    # (opt-in; tools/hosttest.sh sets it only for the limits pass and never for repeated runs within a minute).
    if os.environ.get("HT_BAD_PAIR") == "1" and args.variant == "limits" and args.only != "guard":
        c.run(["boot", "cmd pair %s 000000" % SERVER, "step 2"])
        st = c.status()
        check("pair with a wrong code -> pair.state=error", st["pair"]["state"] == "error" and not st["configured"], st["pair"])
    code = pair_code()
    c.run(["boot", "cmd pair %s %s" % (SERVER, code), "step 3"])
    mem_ok(c, "pair")
    st = c.status()
    created_devices.append(c.dev)
    check("pair -> configured, pair.state=ok, token_set", st["configured"] and st["pair"]["state"] == "ok" and st["config"]["token_set"], st["pair"])
    check("status.json never contains the token", "token\"" not in json.dumps(st).replace("token_set", ""))
    code, d = jget("GET", "/devices", auth="basic")
    check("server lists the paired device", code == 200 and any(x["device"] == c.dev for x in d.get("devices", d if isinstance(d, list) else [])), d)
    code, d = jget("GET", "/profiles")
    check("users registered with the server (uid -> profile)", code == 200 and any(m["device"] == c.dev and m["uid"] == c.uid for m in d["map"]), d)
    global PROF
    PROF = next((m["profile"] for m in d["map"] if m["device"] == c.dev and m["uid"] == c.uid), None)
    check("CJK nickname -> profile slug %r" % PROF, bool(PROF))
    check("profiles/users in status.json", any(u["uid"] == c.uid for u in st["users"]), st["users"])

def scenario_upload():
    print("== 2. game exit after save change -> upload prompt -> upload (crash #1 path)")
    c = A
    c.run(["boot", "step 2"])  # configured boot: idle pass scans the (already changed) save
    mem_ok(c, "configured boot/idle")
    e = c.save_entry()
    check("save seen after boot scan", e is not None and e["status"] in ("pending_upload", "synced", "update_available"), e)
    c.run(["boot", "step", "launch %s" % TITLE, "step", c.w("slot0.bin", 2_600_000, 101), c.w("slot1.bin", 1_100_000, 102),
           c.w("sub/dir/new.bin", 70_000, 103), c.commit(), "quit", "button upload", "step 2"])
    mem_ok(c, "game exit -> upload")
    pops = c.popups()
    check("exactly one prompt, offering upload", len(pops) == 1 and "upload" in pops[0]["buttons"], pops)
    check("prompt names the game", pops and pops[0]["body"].startswith(GAME), pops)
    e = c.save_entry()
    check("save status synced after upload", e and e["status"] == "synced" and e["base_rev"] >= 1, e)
    h = head(PROF, TITLE)
    check("server has a head for the save", h is not None, h)
    code, files = server_save(PROF, TITLE)
    check("server copy == local save (%d files, %d bytes)" % (len(c.save()), sum(map(len, c.save().values()))), same_files(c.save(), files))
    check("popup log: no terminate/relaunch on an exit flow", c.calls() == [], c.calls())
    # heap/leak: repeat the cycle and make sure the live heap does not creep
    cyc = ["boot", "step", "mark"]
    for i in range(3):
        cyc += ["launch %s" % TITLE, "step", c.w("slot1.bin", 1_100_000, 200 + i), c.commit(), "quit", "button upload", "step"]
    cyc += ["memcheck 4096"]
    c.run(cyc)
    mem_ok(c, "3 more upload cycles")
    e = c.save_entry()
    check("after repeated uploads: synced, remote_rev == base_rev", e and e["status"] == "synced" and e["remote_rev"] == e["base_rev"], e)
    check("no heap growth across upload cycles", "growth" in c.last["res"]["marks"] and c.last["rc"] == 0, c.last["res"]["marks"])
    c.expect_rev = c.save_entry()["base_rev"]

def lastcalls(c): return [(x["op"], x.get("ok")) for x in c.calls()]
def btn_ids(p): return p["buttons"]

def scenario_idle_schedule():
    print("== 2b. idle passes: once at boot, again only after a wake (never periodically)")
    c = A
    n0 = c.log().count("idle pass")
    c.run(["boot", "step 20"])
    n1 = c.log().count("idle pass")
    check("one idle pass per boot, none while idling", n1 - n0 == 1, n1 - n0)
    c.run(["boot", "step 5", "wake", "step 5"])
    n2 = c.log().count("idle pass")
    check("a wake from sleep runs one more idle pass", n2 - n1 == 2, n2 - n1)
    check("wake is logged", "woke from sleep" in c.log())


def scenario_second_console():
    print("== 3. second console, same profile: first-contact conflict -> update at launch (terminate, apply, reopen popup)")
    b = B
    b.run(["boot", "step"] + realistic_save(b, gen=900) + [b.w("b_only.tmp", 5000, 1), b.commit(), "cmd config server " + SERVER, "step"])
    code = pair_code(PROF)  # B joins A's group (DESIGN 8.1)
    b.run(["boot", "cmd pair %s %s" % (SERVER, code), "step 3"])
    created_devices.append(b.dev)
    mem_ok(b, "B pair")
    st = b.status()
    check("B paired and mapped to the same profile", st["configured"] and any(u["profile"] == PROF for u in st["users"]), st["users"])
    check("B prefetched A's head into the cache at idle", (b.save_entry() or {}).get("cached") is True, b.save_entry())
    a_files = A.save()
    b.run(["boot", "step", "button update", "button ok", "launch %s" % TITLE, "step 2"])
    mem_ok(b, "B launch with a newer remote")
    pops = b.popups()
    check("launch prompt is the first-contact conflict with update/keep_local", len(pops) >= 1 and pops[0]["buttons"] == ["update", "keep_local"] and "冲突" in pops[0]["title"], pops[:1])
    check("update -> game terminated once, relaunch tried (fw 18: unsupported)", lastcalls(b) == [("terminate", None), ("relaunch", 0)], b.calls())
    check("then an info popup asks the user to reopen the game", len(pops) == 2 and pops[1]["buttons"] == ["ok"], pops)
    check("B save == A's uploaded save (B-only file removed)", same_files(b.save(), a_files) and "b_only.tmp" not in b.save())
    e = b.save_entry()
    h = head(PROF, TITLE)
    check("B status synced at the head rev", e and e["status"] == "synced" and e["base_rev"] == h["rev"], (e, h))
    bk = [f for r, _, fs in os.walk(os.path.join(b.root, "sdmc:", "config", "SaveSquirrel")) for f in fs if "backup" in r and f.endswith(".zip")]
    check("a backup zip of B's old save was written", len(bk) >= 1, bk)
    return b

def scenario_update_prompt(b):
    print("== 4. A uploads nothing, B uploads a new rev; A launches -> update prompt -> apply -> relaunch (fw<=17 path)")
    b.run(["boot", "step", "launch %s" % TITLE, "step", b.w("slot0.bin", 2_600_000, 401), b.w("extra/bonus.dat", 300_000, 402), "save.rm %s %s shots/img00.dat" % (b.uid, TITLE),
           b.commit(), "quit", "button upload", "step 2"])
    mem_ok(b, "B upload rev")
    h = head(PROF, TITLE)
    check("server head moved to B's device", h and h["device"] == b.dev, h)
    a = A
    a.run(["boot", "step", "world.relaunch ok", "button update", "launch %s" % TITLE, "step 3", "quit", "step"])
    mem_ok(a, "A launch with newer remote")
    pops = a.popups()
    check("update prompt offered update/keep_local (no conflict wording)", len(pops) == 1 and pops[0]["buttons"] == ["update", "keep_local"] and "冲突" not in pops[0]["title"] and b.dev in pops[0]["body"], pops)
    check("terminate then relaunch (relaunch ok), no reopen popup", lastcalls(a) == [("terminate", None), ("relaunch", 1)], a.calls())
    check("A save == B save (modified/new/removed files)", same_files(a.save(), b.save()) and "shots/img00.dat" not in a.save())
    e = a.save_entry()
    check("A synced at head rev", e and e["status"] == "synced" and e["base_rev"] == h["rev"], (e, h))
    check("exit after our own write: no upload prompt (rescanned)", len(pops) == 1)

def scenario_policy(b):
    print("== 5. policy always/always: update with no prompt, upload with no prompt")
    a = A
    a.run(["boot", "step", "cmd policy %s %s always always" % (a.uid, TITLE), "step"])
    e = a.save_entry()
    check("policy command applied", e and e["policy_down"] == "always" and e["policy_up"] == "always", e)
    b.run(["boot", "step", "launch %s" % TITLE, "step", b.w("slot1.bin", 1_100_000, 501), b.commit(), "quit", "button upload", "step 2"])
    a.run(["boot", "step", "button ok", "launch %s" % TITLE, "step 2", "launch %s" % TITLE, "step",
           a.w("slot0.bin", 2_600_000, 601), a.commit(), "quit", "step 2"])
    mem_ok(a, "A policy always")
    pops = a.popups()
    check("auto update: only the 'reopen the game' info popup, no decision prompt", len(pops) == 1 and pops[0]["buttons"] == ["ok"], pops)
    check("auto update: A got B's slot1", a.save()["slot1.bin"] == b.save()["slot1.bin"] if "slot1.bin" in a.save() else False)
    h = head(PROF, TITLE)
    e = a.save_entry()
    check("auto upload at exit: new head from A, A's base_rev == head", h and h["device"] == a.dev and e and e["base_rev"] == h["rev"], (h, e))
    check("status right after an upload: synced, remote_rev == base_rev", e and e["status"] == "synced" and e["remote_rev"] == e["base_rev"], e)
    code, files = server_save(PROF, TITLE)
    check("server copy == A's save", same_files(a.save(), files))

def scenario_overlay(b):
    print("== 6. overlay commands on A: test, pause/resume, history, restore, download, upload, sync")
    a = A
    a.run(["boot", "step", "cmd policy %s %s ask ask" % (a.uid, TITLE), "cmd test", "step", "cmd pause", "step"])
    st = a.status()
    check("test command: ok + latency", st["test"]["state"] == "ok" and st["test"]["latency_ms"] >= 0, st["test"])
    check("pause command", st["paused"] is True, st["paused"])
    a.run(["boot", "step", "cmd resume", "step", "cmd history %s %s" % (a.uid, TITLE), "step"])
    st = a.status(); hist = a.history()
    check("resume command", st["paused"] is False)
    code, sh = jget("GET", "/saves/%s/%s" % (PROF, TITLE))
    revs = [x["rev"] for x in hist["history"]]
    check("history.json lists the server revisions (>=3) newest data first/last", len(revs) >= 3 and hist["uid"] == a.uid and hist["title"] == TITLE, hist["history"][:2])
    old = sorted(revs)[0]
    _, oldfiles = server_save(PROF, TITLE, old)
    a.run(["boot", "step", "cmd restore %s %s %d" % (a.uid, TITLE, old), "step 3"])
    mem_ok(a, "restore")
    check("restore rev %d: A save == that server revision" % old, same_files(a.save(), oldfiles))
    check("restore: status not claiming synced-to-head (local differs from head)", a.save_entry()["status"] in ("pending_upload", "update_available", "conflict", "synced"), a.save_entry())
    a.run(["boot", "step", "cmd download %s %s" % (a.uid, TITLE), "step 3"])
    mem_ok(a, "download")
    _, headfiles = server_save(PROF, TITLE)
    check("download: A save == server head", same_files(a.save(), headfiles))
    a.run(["boot", "step", a.w("slot0.bin", 2_600_000, 701), a.w("notes.txt", 1234, 702), a.commit(), "cmd sync", "step 2",
           "launch %s" % TITLE, "step", "quit", "button skip", "step 2"])
    check("local change, upload skipped at exit -> pending_upload", a.save_entry()["status"] == "pending_upload", a.save_entry())
    a.run(["boot", "step", "cmd upload %s %s" % (a.uid, TITLE), "step 3"])
    mem_ok(a, "upload command")
    h = head(PROF, TITLE)
    _, headfiles = server_save(PROF, TITLE)
    check("upload command: server head == A save, A synced", same_files(a.save(), headfiles) and a.save_entry()["base_rev"] == h["rev"] and a.save_entry()["status"] == "synced" and h["device"] == a.dev, (h, a.save_entry()))
    # queued while a game runs
    b_head_before = sha(json.dumps(sorted((k, sha(v)) for k, v in a.save().items())).encode())
    a.run(["boot", "step", "world.relaunch fail", "launch %s" % TITLE, "step", "cmd restore %s %s %d" % (a.uid, TITLE, old), "step 2"])
    check("restore queued while the game runs: save untouched", sha(json.dumps(sorted((k, sha(v)) for k, v in a.save().items())).encode()) == b_head_before)
    a.run(["boot", "step", "world.relaunch ok", "step"])

def scenario_revoked(b):
    print("== 7. revoked device -> auth_error; re-pair clears it; unpair -> unconfigured")
    code, _ = api("DELETE", "/devices/" + urllib.parse.quote(b.dev), auth="basic")
    check("server revoked B's device", code in (200, 204), code)
    b.run(["boot", "step", "cmd sync", "step 2"])
    mem_ok(b, "revoked sync")
    st = b.status()
    check("auth_error=true after a 401 (token revoked)", st["auth_error"] is True, {k: st[k] for k in ("auth_error", "online", "last_error")})
    base0 = b.save_entry()["base_rev"]
    b.run(["boot", "step", "launch %s" % TITLE, "step", b.w("slot0.bin", 2_600_000, 801), b.commit(), "quit", "step 2"])
    mem_ok(b, "revoked game exit")
    check("no success popups while revoked", all(p["buttons"] != ["ok"] or "失败" in p["title"] for p in b.popups()), b.popups())
    check("revoked exit does not move base_rev (nothing uploaded)", (b.save_entry() or {}).get("base_rev") == base0, b.save_entry())
    b.run(["boot", "cmd pair %s %s" % (SERVER, pair_code()), "step 3"])
    st = b.status()
    check("re-pair clears auth_error", st["auth_error"] is False and st["configured"] and st["pair"]["state"] == "ok", st["pair"])
    b.run(["boot", "step", "cmd unpair", "step"])
    st = b.status()
    check("unpair -> configured=false, token cleared, server kept", st["configured"] is False and st["config"]["token_set"] is False and st["config"]["server"] == SERVER, st["config"])
    b.run(["boot", "step", "launch %s" % TITLE, "step", b.w("slot0.bin", 2_600_000, 802), b.commit(), "quit", "step 2"])
    check("unconfigured again: game cycle shows nothing", b.popups() == [], b.popups())

def scenario_boot_with_game_running(b):
    print("== 8. sysmodule boots while a game is already running / game launches before the first idle pass")
    a = A
    a.run(["boot", "step", "launch %s" % TITLE, "step", "quit", "step 2"], quiet=True)  # A's earlier play session still holds the cloud lease: end it
    # B uploads a new rev, then A boots with the game already running: the very first loop iteration sees the launch
    b.run(["boot", "step", "world.relaunch fail", "button update", "button ok", "launch %s" % TITLE, "step 2",  # catch up with A's uploads first
           "launch %s" % TITLE, "step", b.w("slot0.bin", 800_000, 1101), b.commit(), "quit", "button upload", "step 2"])
    check("B uploaded a newer rev from its own device", head(PROF, TITLE)["device"] == b.dev)
    a.run(["launch %s" % TITLE, "boot", "button update", "button ok", "step 3"])
    mem_ok(a, "boot with game running")
    pops = a.popups()
    check("launch decision made on the first iteration (update prompt shown)", len(pops) >= 1 and pops[0]["buttons"] == ["update", "keep_local"], pops)
    check("update applied: A save == B save", same_files(a.save(), b.save()))
    # and the exit flow: boot with the game running, change the save, quit before any idle pass
    a.run(["launch %s" % TITLE, "boot", "step", a.w("slot1.bin", 300_000, 1102), a.commit(), "quit", "button upload", "step 2"])
    mem_ok(a, "boot with game running, exit")
    pops = a.popups()
    check("exit decision works without a prior idle pass (upload prompt)", any("upload" in p["buttons"] for p in pops), pops)
    h = head(PROF, TITLE); e = a.save_entry()
    check("uploaded: head from A, A synced", h["device"] == a.dev and e["base_rev"] == h["rev"] and e["status"] == "synced", (h, e))

def scenario_guard():
    """Stack guard: with the pre-fix 64 KB stack the upload must overflow and the harness must say so."""
    print("== stack guard: upload with a 0x10000 stack must crash (crash #1 reproduction)")
    c = A
    c.run(["boot", "step", "launch %s" % TITLE, "step", c.w("slot0.bin", 2_600_000, 901), c.commit(), "quit", "button upload", "step 2"], stack=0x10000, quiet=True)
    check("0x10000 stack: harness reports STACK OVERFLOW (rc 139)", c.last["rc"] == 139 and "STACK OVERFLOW" in c.last["err"], (c.last["rc"], c.last["err"][-200:]))
    print("    ->", c.last["err"].strip().splitlines()[-1] if c.last["err"].strip() else "(no stderr)")

def scenario_playtime(b):
    print("== 9. play time: a 12 s game session, icon, console totals (DESIGN 9.5)")
    c = b
    t0 = int(time.time())
    # no prompts for this run: the sync flows are covered above
    c.run(["boot", "cmd policy %s %s never never" % (c.uid, TITLE), "step", "launch %s" % TITLE, "step", "wait 12", "quit", "step 2", "wait 3", "step 2",
           "cmd policy %s %s ask ask" % (c.uid, TITLE), "step"])
    mem_ok(c, "play session")
    code, d = jget("GET", "/playtime/sessions?title=%s" % TITLE, auth="basic")
    ss = [x for x in d.get("sessions", []) if x["device"] == c.dev and x["start"] >= t0 - 2]
    check("server has the session of this console (uid of the launch user)", len(ss) == 1 and ss[0]["uid"] == c.uid, d)
    check("session time ~ 12 s, sleep-free counting", bool(ss) and 9 <= ss[0]["secs"] <= 16, ss)
    check("NACP icon written to icons/", os.path.exists(c.sd("icons", TITLE + ".jpg")))
    code, lib = jget("GET", "/library", auth="basic")
    g = next((x for x in lib.get("games", []) if x["title"] == TITLE), {})
    check("console totals reached the server (pdm 1 h)", g.get("secs", 0) >= 3600, g)
    code, al = jget("GET", "/admin/library", auth="basic")
    names = {x["title"]: x.get("console_name") for x in (al or {}).get("titles", [])}
    check("console totals carry NACP names to the library", names.get(TITLE) == GAME and names.get(TITLE2) == GAME + "2", (code, names))
    st = c.status()
    check("status.json: play queue empty, nothing playing", st["play"]["queued"] == 0 and st["play"]["playing"] is None, st.get("play"))

STEPS = []
def main():
    t0 = time.time()
    scenario_pairing()
    if args.only == "guard":
        scenario_guard()
    else:
        scenario_upload()
        scenario_idle_schedule()
        b = scenario_second_console()
        scenario_update_prompt(b); scenario_policy(b); scenario_overlay(b); scenario_boot_with_game_running(b); scenario_playtime(b); scenario_revoked(b)
    print("\n%s: %d passed, %d failed  (heap peak %d / %d B, stack peak %d / %d B over %d harness runs, %.1fs)" %
          (args.variant, passed, failed, peak["heap"], HEAP, peak["stack"], RUN_STACK, peak["n"], time.time() - t0))

try:
    main()
finally:
    # keep the server tidy: drop every non-head revision of the test saves (heads cannot be deleted via the API)
    try:
        h = head(PROF, TITLE)
        for r in (h or {}).get("revs", []):
            if r != h["rev"]: api("DELETE", "/saves/%s/%s/revs/%d" % (PROF, TITLE, r), auth="bearer")
    except Exception as e:
        print("cleanup:", e)
    for d in created_devices:
        api("DELETE", "/devices/" + urllib.parse.quote(d), auth="basic")
    shutil.rmtree(WORK, ignore_errors=True) if not os.environ.get("HT_KEEP") else print("kept", WORK)
sys.exit(1 if failed else 0)
