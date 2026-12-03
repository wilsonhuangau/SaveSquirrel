#!/bin/sh
# Build SaveSquirrel.ovl inside the nxzoo-build image (devkitPro + libnx). Usage: ./build.sh [make args]
set -e
cd "$(dirname "$0")"
exec docker run --rm -v "$PWD:/src" -w /src -e DEVKITPRO=/opt/devkitpro \
  -e PATH=/opt/devkitpro/devkitA64/bin:/usr/local/bin:/usr/bin:/bin nxzoo-build make "$@"
