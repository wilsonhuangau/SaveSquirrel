#!/usr/bin/env bash
# End-to-end smoke test of savesync-server (v2 API + JKSV WebDAV view) against a running server.
# Usage: tools/smoke.sh   runs against a throwaway server (tools/testserver.sh); never touches ./data.
# To test an existing server: SAVESYNC_TEST_URL=http://host:8080 SAVESYNC_TOKEN=.. SAVESYNC_USER=.. SAVESYNC_PASS=.. tools/smoke.sh
# Needs: curl, python3, cargo, openssl.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/testserver.sh
testserver_start || exit 2
BASE=$TS_URL
RUN=$$
NICK="smoke-$RUN"
UID1=a1$(printf '%030x' "$RUN")
UID2=b2$(printf '%030x' "$RUN")
TITLE=01006a800016e000
TITLE_UP=$(echo "$TITLE" | tr a-f A-F)
OTHER_TITLE=0100000000001000
T=$(mktemp -d); trap 'rm -rf "$T"; testserver_stop' EXIT
pass=0; fail=0
ok()  { echo "  ok   $1"; pass=$((pass+1)); }
bad() { echo "  FAIL $1"; fail=$((fail+1)); }
check() { [ $# = 3 ] && [ "$2" = "$3" ] && ok "$1 ($2)" || bad "$1: got $2 want $3"; }
sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
jget() { python3 -c 'import json,sys;d=json.load(open(sys.argv[1]))
for k in sys.argv[2].split("."): d=d[int(k)] if k.lstrip("-").isdigit() else d[k]
print(str(d).lower() if isinstance(d,bool) else d)' "$T/out" "$1"; }
api()  { local m=$1 p=$2; shift 2; curl -s -o "$T/out" -w '%{http_code}' -X "$m" -H "Authorization: Bearer $SAVESYNC_TOKEN" "$@" "$BASE/api/v2$p"; }
DAV()  { curl -s -o "$T/dav" -w '%{http_code}' -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$@"; }

reg() { # device uid nickname -> http code (body in $T/out)
  local body; body=$(python3 -c 'import json,sys;print(json.dumps({"device":sys.argv[1],"users":[{"uid":sys.argv[2],"nickname":sys.argv[3]}]}))' "$1" "$2" "$3")
  api POST /devices/register -H 'Content-Type: application/json' -d "$body"
}

# mkzip.py OUT TITLE UID CONTENT [nometa]: JKSV-style zip (files + .nx_save_meta.bin); prints the content hash
cat > "$T/mkzip.py" <<'PY'
import hashlib, struct, sys, zipfile
out, title, uid, content = sys.argv[1:5]
meta = len(sys.argv) < 6
files = {"save.bin": content.encode(), "sub/m.txt": b"meta"}
dirs = ["empty/"]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for d in dirs:
        zi = zipfile.ZipInfo(d, (2020, 1, 1, 0, 0, 0)); zi.external_attr = 0o40755 << 16
        z.writestr(zi, b"")
    for p, b in sorted(files.items()):
        zi = zipfile.ZipInfo(p, (2020, 1, 1, 0, 0, 0)); zi.compress_type = zipfile.ZIP_DEFLATED
        z.writestr(zi, b)
    if meta:
        m = struct.pack("<IBQ16sQBBHQQIQQQB", 0x56534B4A, 1, int(title, 16), bytes.fromhex(uid), 0, 1, 0, 0, 0,
                        1700000000, 0, 0x800000, 0x400000, 7, 1)
        assert len(m) == 86
        z.writestr(".nx_save_meta.bin", m)
ents = {}
for d in dirs: ents[d.rstrip("/")] = "D %s\n" % d.rstrip("/")
for p, b in files.items():
    parts = p.split("/")
    for i in range(1, len(parts)):
        q = "/".join(parts[:i]); ents.setdefault(q, "D %s\n" % q)
    ents[p] = "F %s %d %s\n" % (p, len(b), hashlib.sha256(b).hexdigest())
print(hashlib.sha256("".join(ents[k] for k in sorted(ents)).encode()).hexdigest())
PY
mkzip() { python3 "$T/mkzip.py" "$T/$1" "$2" "$3" "$4" ${5:+$5}; }   # prints content hash
upload() { # file profile title content base [extra curl args]  -> http code
  local f=$1 prof=$2 title=$3 content=$4 base=$5; shift 5
  api PUT "/saves/$prof/$title/data" --data-binary @"$T/$f" -H "X-Device: ${DEVICE:-smoke-a}" -H "X-Save-Sha256: ${SHA_OVERRIDE:-$(sha "$T/$f")}" \
    -H "X-Save-Content: $content" -H "X-Save-Base-Rev: $base" "$@"
}
SHA_OVERRIDE=
upload_sha() { SHA_OVERRIDE=$1; shift; upload "$@"; SHA_OVERRIDE=''; }

# JKSV's PROPFIND parsing rules; prints "href<TAB>dir|file" per entry. Fails the script on a rule violation.
cat > "$T/parse.py" <<'PY'
import sys, xml.etree.ElementTree as ET
root = ET.parse(sys.argv[1]).getroot()
child = lambda e, n: next((c for c in e if c.tag.split('}')[-1] == n), None)
for resp in root:
    href, ps = child(resp, 'href'), child(resp, 'propstat')
    prop = child(ps, 'prop') if ps is not None else None
    rt = child(prop, 'resourcetype') if prop is not None else None
    assert href is not None and rt is not None, "missing href/resourcetype"
    isdir = child(rt, 'collection') is not None
    if not isdir:
        assert child(prop, 'getcontentlength') is not None, "file without getcontentlength"
    print(href.text, "dir" if isdir else "file", sep="\t")
PY
files_of() { python3 "$T/parse.py" "$T/dav" | awk -F'\t' '$2=="file"{print $1}'; }

echo "== API @ $BASE"
check "ping" "$(api GET /ping)" 200
check "ping version" "$(jget ok)" true
check "no token -> 401" "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/v2/ping")" 401
check "wrong token -> 401" "$(curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer nope' "$BASE/api/v2/ping")" 401
check "basic auth works for the API" "$(curl -s -o /dev/null -w '%{http_code}' -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE/api/v2/ping")" 200
check "v1 is gone" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v1/ping")" 404

echo "== profiles"
check "register console A" "$(reg smoke-a "$UID1" "$NICK")" 200
PROF=$(jget map.0.profile)
case "$PROF" in g-????????) ok "new member gets its own group ($PROF)";; *) bad "group id: $PROF";; esac
check "register console B (other uid, same nickname, other case)" "$(reg smoke-b "$UID2" "$(echo "$NICK" | tr a-z A-Z)")" 200
[ "$(jget map.0.profile)" != "$PROF" ] && ok "same nickname does not share a group" || bad "nickname matched a group"
MV=$(python3 -c 'import json,sys;print(json.dumps({"device":"smoke-b","uid":sys.argv[1],"profile":sys.argv[2]}))' "$UID2" "$PROF")
check "move console B's user into group A" "$(api PUT /profiles/map -H 'Content-Type: application/json' -d "$MV")" 200
check "same group on both consoles" "$(reg smoke-b "$UID2" "$(echo "$NICK" | tr a-z A-Z)") $(jget map.0.profile)" "200 $PROF"
RN=$(python3 -c 'import json,sys;print(json.dumps({"name":sys.argv[1]}))' "$NICK")
check "rename the group to the nickname (file names follow it)" "$(api PUT "/groups/$PROF" -H 'Content-Type: application/json' -d "$RN")" 200
check "groups list" "$(api GET /groups)" 200
check "profiles list" "$(api GET /profiles)" 200
python3 - "$T/out" "$PROF" "$UID1" "$UID2" <<'PY' && ok "mappings listed" || bad "mappings listed"
import json, sys
d = json.load(open(sys.argv[1])); prof, u1, u2 = sys.argv[2:5]
assert any(p["id"] == prof for p in d["profiles"])
assert {(m["device"], m["uid"]) for m in d["map"] if m["profile"] == prof} >= {("smoke-a", u1), ("smoke-b", u2)}
PY

echo "== upload / dedup / conflict"
CA=$(mkzip a.zip $TITLE $UID1 "AAAA-$RUN"); CB=$(mkzip b.zip $TITLE $UID1 "BBBB-$RUN"); CA2=$(mkzip a2.zip $TITLE $UID2 "AAAA-$RUN")
check "upload A" "$(upload a.zip "$PROF" $TITLE "$CA" 0 -H 'X-Title-Name: Smoke%20Test%20Game')" 200
check "rev 1" "$(jget rev)" 1
revA=1
check "same content from console B (other uid in meta) -> unchanged" "$(DEVICE=smoke-b upload a2.zip "$PROF" $TITLE "$CA" 0)/$(jget unchanged)" "200/true"
check "stale base -> 409" "$(upload b.zip "$PROF" $TITLE "$CB" 0)" 409
check "409 names the head" "$(jget rev)/$(jget device)" "1/smoke-a"
check "upload B on head" "$(upload b.zip "$PROF" $TITLE "$CB" $revA)" 200
revB=$(jget rev)
check "force overrides a wrong base" "$(upload a.zip "$PROF" $TITLE "$CA" 0 -H 'X-Save-Force: 1')" 200
revC=$(jget rev)
check "meta + history" "$(api GET /saves/$PROF/$TITLE)" 200
check "history length" "$(jget history | python3 -c 'import ast,sys;print(len(ast.literal_eval(sys.stdin.read())))')" 3
check "listing has the save" "$(api GET "/saves?profile=$PROF")" 200
check "listing head rev" "$(jget 0.rev)/$(jget 0.revisions)/$(jget 0.title_name)" "$revC/3/Smoke Test Game"

echo "== rejections (400/413)"
mkzip nometa.zip $TITLE $UID1 "x" nometa >/dev/null
check "zip without meta -> 400" "$(upload nometa.zip "$PROF" $TITLE "$CA" $revC)" 400
OC=$(mkzip other.zip $OTHER_TITLE $UID1 "x")
check "applicationID != URL title -> 400" "$(upload other.zip "$PROF" $TITLE "$OC" $revC)" 400
check "wrong X-Save-Sha256 -> 400" "$(upload_sha 0000000000000000000000000000000000000000000000000000000000000000 a.zip "$PROF" $TITLE "$CA" $revC)" 400
check "wrong X-Save-Content -> 400" "$(upload b.zip "$PROF" $TITLE "$(printf '0%.0s' $(seq 64))" $revC)" 400
echo "not a zip" > "$T/junk.zip"
check "not a zip -> 400" "$(upload junk.zip "$PROF" $TITLE "$CA" $revC)" 400
check "missing headers -> 400" "$(api PUT /saves/$PROF/$TITLE/data --data-binary @"$T/a.zip" -H 'X-Device: smoke-a')" 400
check "unknown profile -> 404" "$(upload a.zip no-such-profile-$RUN $TITLE "$CA" 0)" 404
check "bad profile slug -> 400" "$(api GET /saves/BAD_PROFILE/$TITLE)" 400
check "bad title -> 400" "$(api GET /saves/$PROF/0100ABCDEF012345)" 400
check "path traversal -> 400" "$(api GET "/saves/..%2F..%2Fetc/$TITLE/data")" 400

echo "== download integrity / history"
check "download head" "$(curl -s -D "$T/h" -o "$T/dl.zip" -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v2/saves/$PROF/$TITLE/data")" 200
check "download sha == X-Save-Sha256" "$(sha "$T/dl.zip")" "$(grep -i '^x-save-sha256' "$T/h" | tr -d '\r' | awk '{print $2}')"
check "X-Save-Content header" "$(grep -i '^x-save-content' "$T/h" | tr -d '\r' | awk '{print $2}')" "$CA"
cmp -s "$T/dl.zip" "$T/a.zip" && ok "download == A (head r$revC)" || bad "download != A"
check "download old rev" "$(curl -s -o "$T/dl2.zip" -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v2/saves/$PROF/$TITLE/data?rev=$revB")" 200
cmp -s "$T/dl2.zip" "$T/b.zip" && ok "rev $revB == B" || bad "rev $revB != B"
check "unknown rev -> 404" "$(api GET "/saves/$PROF/$TITLE/data?rev=999")" 404

echo "== leases"
check "lease by other device" "$(api POST /saves/$PROF/$TITLE/lease -H 'X-Device: smoke-b')" 200
check "download while leased -> 423" "$(api GET /saves/$PROF/$TITLE/data -H 'X-Device: smoke-a')" 423
check "upload while leased -> 423" "$(upload b.zip "$PROF" $TITLE "$CB" $revC)" 423
check "force download while leased" "$(api GET "/saves/$PROF/$TITLE/data?force=1" -H 'X-Device: smoke-a')" 200
check "release lease" "$(api DELETE /saves/$PROF/$TITLE/lease -H 'X-Device: smoke-b')" 200
check "download after release" "$(api GET /saves/$PROF/$TITLE/data -H 'X-Device: smoke-a')" 200

echo "== rollback / delete revision"
check "rollback to B" "$(api POST "/saves/$PROF/$TITLE/rollback?rev=$revB" -H 'X-Device: web')" 200
revD=$(jget rev)
check "rollback made a new head" "$((revD > revC))" 1
check "head is B again" "$(curl -s -o "$T/dl3.zip" -H "Authorization: Bearer $SAVESYNC_TOKEN" -w '%{http_code}' "$BASE/api/v2/saves/$PROF/$TITLE/data")" 200
cmp -s "$T/dl3.zip" "$T/b.zip" && ok "rolled-back head == B" || bad "rolled-back head != B"
check "delete head -> 400" "$(api DELETE /saves/$PROF/$TITLE/revs/$revD)" 400
check "delete old revision" "$(api DELETE /saves/$PROF/$TITLE/revs/$revA)" 200
check "deleted revision gone" "$(api GET "/saves/$PROF/$TITLE/data?rev=$revA")" 404

echo "== pairing / device tokens"
check "pair/start needs Basic (device master token -> 401)" "$(api POST /pair/start)" 401
check "pair/start" "$(curl -s -o "$T/out" -w '%{http_code}' -X POST -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE/api/v2/pair/start")" 200
CODE=$(jget code)
[ ${#CODE} = 6 ] && ok "6-digit code" || bad "code: $CODE"
PDEV="smoke-pair-$RUN"
PBODY=$(python3 -c 'import json,sys;print(json.dumps({"code":sys.argv[1],"device":sys.argv[2]}))' "$CODE" "$PDEV")
check "pair (no auth)" "$(curl -s -o "$T/out" -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d "$PBODY" "$BASE/api/v2/pair")" 200
DTOK=$(jget token)
check "code is single use" "$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d "$PBODY" "$BASE/api/v2/pair")" 403
check "device token works" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $DTOK" "$BASE/api/v2/ping")" 200
check "device token on saves list" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $DTOK" "$BASE/api/v2/saves")" 200
check "device token cannot open account data" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $DTOK" "$BASE/api/v2/auth/me")" 401
check "list devices (Basic)" "$(curl -s -o "$T/out" -w '%{http_code}' -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE/api/v2/devices")" 200
grep -q "$PDEV" "$T/out" && ! grep -q "$DTOK" "$T/out" && ok "device listed, token not exposed" || bad "device listing"
check "revoke" "$(curl -s -o /dev/null -w '%{http_code}' -X DELETE -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE/api/v2/devices/$PDEV")" 200
check "revoked token -> 401" "$(curl -s -o "$T/out" -w '%{http_code}' -H "Authorization: Bearer $DTOK" "$BASE/api/v2/ping")" 401
grep -q 'device revoked' "$T/out" && ok "body says device revoked" || bad "revoked body"

echo "== Web UI"
check "ui page is public (login form)" "$(curl -s -o "$T/ui" -w '%{http_code}' "$BASE/")" 200
grep -q 'app.js' "$T/ui" && ok "ui page loads the app" || bad "ui page lacks app.js"
check "account data without login -> 401" "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/v2/auth/me")" 401
check "master token does not open account data" "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v2/auth/me")" 401
check "account data with login" "$(curl -s -o /dev/null -w '%{http_code}' -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE/api/v2/auth/me")" 200
python3 -c 'import json,sys;print(json.dumps({"username":sys.argv[1],"password":sys.argv[2]}))' "$SAVESYNC_USER" "$SAVESYNC_PASS" > "$T/login.json"
code=$(curl -s -o "$T/login.out" -w '%{http_code}' -H 'Content-Type: application/json' --data-binary @"$T/login.json" "$BASE/api/v2/auth/login")
check "login endpoint" "$code" 200
[ "$code" = 200 ] || cat "$T/login.out"

echo "== WebDAV as JKSV does it (origin=$BASE basepath=dav)"
check "dav without login -> 401" "$(curl -s -o /dev/null -w '%{http_code}' -X PROPFIND "$BASE/dav/")" 401
check "dav with the device token -> 401" "$(curl -s -o /dev/null -w '%{http_code}' -X PROPFIND -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/dav/")" 401
check "PROPFIND root" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/")" 207
python3 "$T/parse.py" "$T/dav" > "$T/root.txt" && ok "root listing satisfies JKSV's parser" || bad "root listing parse"
grep -q "/dav/$TITLE_UP/" "$T/root.txt" && ok "uppercase title-id folder listed" || bad "no $TITLE_UP folder"

check "PROPFIND title folder" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$TITLE_UP/")" 207
python3 "$T/parse.py" "$T/dav" >/dev/null && ok "folder listing satisfies JKSV's parser" || bad "folder listing parse"
HEADHREF=$(files_of | grep "r$revD\.zip" | head -1)
OLDHREF=$(files_of | grep "r$revB\.zip" | head -1)
[ -n "$HEADHREF" ] && ok "head revision listed: $(basename "$HEADHREF")" || bad "head revision not listed"
case "$HEADHREF" in *"$(echo "$NICK" | sed 's/-/%2D/')"*|*"$NICK"*) ok "file name starts with the profile name";; *) bad "file name lacks profile name: $HEADHREF";; esac
check "GET listed file via origin+href" "$(curl -s -o "$T/dav.zip" -w '%{http_code}' -u "$SAVESYNC_USER:$SAVESYNC_PASS" "$BASE$HEADHREF")" 200
check "GET of listed revision is the exact zip" "$(cmp -s "$T/dav.zip" "$T/b.zip" && echo same || echo different)" same
check "DELETE head via dav -> 403" "$(DAV -X DELETE "$BASE$HEADHREF")" 403
check "MOVE (rename) -> 403" "$(DAV -X MOVE -H "Destination: $BASE/dav/$TITLE_UP/renamed.zip" "$BASE$HEADHREF")" 403
check "DELETE folder -> 403" "$(DAV -X DELETE "$BASE/dav/$TITLE_UP/")" 403
check "MKCOL inside a title folder -> 403" "$(DAV -X MKCOL "$BASE/dav/$TITLE_UP/sub/")" 403

DIR="Smoke Game $RUN"; DIRQ=$(python3 -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1]))' "$DIR")
check "MKCOL unknown name = pending alias" "$(DAV -X MKCOL "$BASE/dav/$DIRQ/")" 201
check "alias folder listed (empty)" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$DIRQ/")" 207
[ "$(python3 "$T/parse.py" "$T/dav" | wc -l | tr -d ' ')" = 1 ] && ok "pending alias folder is empty" || bad "pending alias not empty"
CJ=$(mkzip jksv.zip $TITLE $UID1 "from-jksv-$RUN")
FN=$(python3 -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1]))' "Other Nick - 2026.11.25 @ 15.40.00.zip")
check "JKSV PUT zip into the alias folder" "$(DAV -T "$T/jksv.zip" "$BASE/dav/$DIRQ/$FN")" 201
check "listing shows the upload as head for the mapped profile" "$(api GET "/saves?profile=$PROF")" 200
check "head device/content" "$(jget 0.device)/$(jget 0.content)" "jksv/$CJ"
JREV=$(jget 0.rev)
check "consoles download the JKSV zip as head" "$(curl -s -o "$T/dl4.zip" -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v2/saves/$PROF/$TITLE/data")" 200
cmp -s "$T/dl4.zip" "$T/jksv.zip" && ok "head == the JKSV zip" || bad "head != JKSV zip"
check "alias and uppercase folder both list it" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$DIRQ/")" 207
files_of | grep -q "r$JREV\.zip" && ok "alias folder lists r$JREV" || bad "alias folder lacks r$JREV"
check "uppercase folder" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$TITLE_UP/")" 207
files_of | grep -q "r$JREV\.zip" && ok "uppercase folder lists r$JREV" || bad "uppercase folder lacks r$JREV"
check "zip without meta -> 415" "$(DAV -T "$T/nometa.zip" "$BASE/dav/$DIRQ/x.zip")" 415
check "non-zip file -> 415" "$(DAV -T "$T/junk.zip" "$BASE/dav/$DIRQ/notes.txt")" 415
check "garbage .zip -> 415" "$(DAV -T "$T/junk.zip" "$BASE/dav/$DIRQ/junk.zip")" 415
DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$DIRQ/" >/dev/null
JHREF=$(files_of | grep "r$JREV\.zip" | head -1); OLDHREF=$(files_of | grep "r$revB\.zip" | head -1)
[ -n "$OLDHREF" ] || bad "r$revB not listed"
check "DELETE new head via dav -> 403" "$(DAV -X DELETE "$BASE$JHREF")" 403
check "DELETE older revision via dav -> 204" "$(DAV -X DELETE "$BASE$OLDHREF")" 204
check "deleted revision gone from the API" "$(api GET "/saves/$PROF/$TITLE/data?rev=$revB")" 404

echo "== persistence"
if [ -z "${1:-}" ] && command -v docker >/dev/null && docker compose ps --status running --services 2>/dev/null | grep -q savesync; then
  docker compose restart savesync >/dev/null 2>&1
  for i in $(seq 30); do [ "$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $SAVESYNC_TOKEN" "$BASE/api/v2/ping")" = 200 ] && break; sleep 1; done
  check "head survives a restart" "$(api GET "/saves?profile=$PROF")/$(jget 0.rev)/$(jget 0.content)" "200/$JREV/$CJ"
  check "profile mapping survives a restart" "$(reg smoke-b "$UID2" whatever)/$(jget map.0.profile)" "200/$PROF"
  check "alias folder survives a restart" "$(DAV -X PROPFIND -H 'Depth: 1' "$BASE/dav/$DIRQ/")" 207
else
  echo "  skip (remote server or docker compose not running here)"
fi

echo
echo "passed $pass, failed $fail"
[ "$fail" = 0 ]
