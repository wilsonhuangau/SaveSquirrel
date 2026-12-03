#!/usr/bin/env bash
# Throwaway savesync-server for the test scripts (source this file; do not run it).
#   . tools/testserver.sh; testserver_start    # sets and exports TS_URL TS_PORT SAVESYNC_TOKEN SAVESYNC_USER SAVESYNC_PASS
#   testserver_stop                            # kill the server and delete its temp data dir (also runs on EXIT)
# The server is the native release build (server/target/release/savesync-server) on 127.0.0.1, a free port, a fresh
# mktemp data dir and random credentials, so tests never touch ./data or a running docker server.
# Opt-in to an existing server (real deployment): set SAVESYNC_TEST_URL plus SAVESYNC_TOKEN, SAVESYNC_USER and
# SAVESYNC_PASS in the environment; nothing is started then, and the tests leave their devices/groups/saves there.
TS_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
TS_PID=""; TS_DIR=""

testserver_stop() {
  [ -n "$TS_PID" ] && kill "$TS_PID" 2>/dev/null && wait "$TS_PID" 2>/dev/null
  TS_PID=""
  [ -n "$TS_DIR" ] && rm -rf "$TS_DIR"
  TS_DIR=""
  return 0
}

testserver_start() {
  if [ -n "${SAVESYNC_TEST_URL:-}" ]; then
    : "${SAVESYNC_TOKEN:?SAVESYNC_TEST_URL is set: also set SAVESYNC_TOKEN, SAVESYNC_USER, SAVESYNC_PASS}"
    : "${SAVESYNC_USER:?set SAVESYNC_USER}" "${SAVESYNC_PASS:?set SAVESYNC_PASS}"
    TS_URL=${SAVESYNC_TEST_URL%/}
    TS_PORT=${TS_URL##*:}
    echo "== using existing server $TS_URL (SAVESYNC_TEST_URL); tests will write to it"
    export TS_URL TS_PORT SAVESYNC_TOKEN SAVESYNC_USER SAVESYNC_PASS
    return 0
  fi
  echo "== building server"
  (cd "$TS_ROOT/server" && cargo build --release -q) || { echo "server build failed"; return 2; }
  TS_DIR=$(mktemp -d "${TMPDIR:-/tmp}/savesync-test.XXXXXX")
  trap testserver_stop EXIT
  trap 'testserver_stop; exit 130' INT TERM
  TS_PORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
  export SAVESYNC_TOKEN=$(openssl rand -hex 24) SAVESYNC_USER=test-$(openssl rand -hex 4) SAVESYNC_PASS=$(openssl rand -hex 12)
  SAVESYNC_DATA="$TS_DIR/data" SAVESYNC_LISTEN="127.0.0.1:$TS_PORT" \
    "$TS_ROOT/server/target/release/savesync-server" >"$TS_DIR/server.log" 2>&1 &
  TS_PID=$!
  TS_URL="http://127.0.0.1:$TS_PORT"
  local _
  for _ in $(seq 50); do
    curl -sf "$TS_URL/api/v2/ping" -H "Authorization: Bearer $SAVESYNC_TOKEN" >/dev/null 2>&1 && break
    kill -0 "$TS_PID" 2>/dev/null || { echo "test server died:"; cat "$TS_DIR/server.log"; testserver_stop; return 2; }
    sleep 0.2
  done
  curl -sf "$TS_URL/api/v2/ping" -H "Authorization: Bearer $SAVESYNC_TOKEN" >/dev/null 2>&1 \
    || { echo "test server did not come up:"; cat "$TS_DIR/server.log"; testserver_stop; return 2; }
  echo "== throwaway server $TS_URL (data $TS_DIR/data)"
  export TS_URL TS_PORT
}
