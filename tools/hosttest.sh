#!/usr/bin/env bash
# Host test of the Switch sysmodule: the real C shell (switch/sysmodule/source) + real Rust core, built on macOS/Linux
# against a libnx stub, run under the console's limits (main-thread stack from perms.json, INNER_HEAP_SIZE from main.c)
# against a throwaway local server (tools/testserver.sh). Targets: limits (no sanitizers, stack watermark), asan (ASan+UBSan), guard (the
# pre-fix 64 KB stack must overflow on upload). Usage: tools/hosttest.sh   (needs clang, cargo, python3, openssl)
set -uo pipefail
cd "$(dirname "$0")/.."
H=switch/sysmodule/hosttest
# throwaway server by default (tools/testserver.sh); SAVESYNC_TEST_URL + SAVESYNC_TOKEN/USER/PASS target an existing one
. tools/testserver.sh
testserver_start || exit 2
echo "== build"
make -s -C "$H" >/tmp/hosttest-build.log 2>&1 || { cat /tmp/hosttest-build.log; echo "BUILD FAILED"; exit 2; }
common=(--perms switch/sysmodule/perms.json --main switch/sysmodule/source/main.c)
rc=0; total_pass=0; total_fail=0
run() { # name args...
  local name=$1; shift
  echo; echo "######## $name"
  python3 "$H/scenarios.py" --server "$TS_URL" "$@" "${common[@]}" | tee "/tmp/hosttest-$name.log"
  local r=${PIPESTATUS[0]}
  [ "$r" = 0 ] || rc=1
  local line; line=$(grep -E ': [0-9]+ passed, [0-9]+ failed' "/tmp/hosttest-$name.log" | tail -1)
  total_pass=$((total_pass + $(echo "$line" | sed -E 's/.*: ([0-9]+) passed.*/\1/')))
  total_fail=$((total_fail + $(echo "$line" | sed -E 's/.* ([0-9]+) failed.*/\1/')))
}
# HT_BAD_PAIR=1 adds a wrong-code pairing attempt (the server allows 5 failures/min globally, so it is opt-in)
run limits --variant limits --bin "$H/build/hosttest-limits"
run asan --variant asan --bin "$H/build/hosttest-asan"
run guard --variant limits --only guard --bin "$H/build/hosttest-limits"
echo; echo "hosttest: $total_pass passed, $total_fail failed"
[ "$rc" = 0 ] && [ "$total_fail" = 0 ] && echo "HOSTTEST OK" || { echo "HOSTTEST FAILED"; exit 1; }
