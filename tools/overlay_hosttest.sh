#!/usr/bin/env bash
# Host test of the Switch overlay: compiles switch/overlay/source/main.cpp UNCHANGED against a mock of libultrahand
# (switch/overlay/hosttest/include/tesla.hpp) with AddressSanitizer + UBSan, then runs scripted scenarios and a
# seeded fuzz run (random input + random status.json/history.json mutations).
# Usage: tools/overlay_hosttest.sh [scenarios|fuzz|all] [seed] [frames]       (default: all 1 20000)
# Env:   HOSTTEST_MAIN=<path to an alternative main.cpp>   (used to prove the harness catches known bugs)
#        CXX=<compiler>  (default clang++/c++)
set -euo pipefail
cd "$(dirname "$0")/../switch/overlay"
CXX=${CXX:-$(command -v clang++ || command -v c++)}
OUT=${HOSTTEST_OUT:-$(mktemp -d)/overlay_hosttest}
MAIN_DIR=${HOSTTEST_MAIN:+$(cd "$(dirname "$HOSTTEST_MAIN")" && pwd)}
CPPFLAGS=(-std=c++20 -g -O1 -fno-omit-frame-pointer -fsanitize=address,undefined -fno-sanitize-recover=undefined
          -Wall -Wextra -Wno-unused-parameter -Wno-unused-function -Wno-unused-lambda-capture
          -DSS_DIR='"hostsd/config/SaveSquirrel"' -Ihosttest/include -Isource ${HOSTTEST_CXXFLAGS:-})
if [ -n "${HOSTTEST_MAIN:-}" ]; then # scratch copy of main.cpp (e.g. with the focus fix removed); model.hpp/json.hpp from source/
  SCRATCH=$(mktemp -d); cp source/model.hpp source/json.hpp "$SCRATCH"/; cp "$HOSTTEST_MAIN" "$SCRATCH/main.cpp"
  sed "s#\"../source/main.cpp\"#\"$SCRATCH/main.cpp\"#" hosttest/hosttest.cpp > "$SCRATCH/hosttest.cpp"
  SRC="$SCRATCH/hosttest.cpp"; CPPFLAGS+=(-Ihosttest -I"$SCRATCH")
else
  SRC=hosttest/hosttest.cpp
fi
mkdir -p "$(dirname "$OUT")"
"$CXX" "${CPPFLAGS[@]}" "$SRC" -o "$OUT"
export ASAN_OPTIONS=${ASAN_OPTIONS:-detect_stack_use_after_return=1:abort_on_error=0:halt_on_error=1}
export UBSAN_OPTIONS=${UBSAN_OPTIONS:-print_stacktrace=1:halt_on_error=1}
"$OUT" "${1:-all}" "${2:-1}" "${3:-20000}"
