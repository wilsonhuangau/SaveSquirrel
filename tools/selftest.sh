#!/usr/bin/env bash
# CLI selftest against a throwaway server (see tools/testserver.sh; SAVESYNC_TEST_URL + creds envs target an existing one).
# Usage: tools/selftest.sh   (builds server/ and, if missing, cli/)
set -uo pipefail
cd "$(dirname "$0")/.."
. tools/testserver.sh
testserver_start || exit 2
(cd cli && cargo build --release -q) || exit 2
cli/target/release/savesync-cli selftest "$TS_URL" "$SAVESYNC_TOKEN"
