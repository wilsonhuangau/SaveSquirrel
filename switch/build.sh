#!/usr/bin/env bash
# SaveSquirrel Switch build: Rust core (staticlib) -> sysmodule (exefs.nsp) -> overlay (if present) -> out/
# Needs docker + the `nxzoo-build` image. Rust target dir lives in the named volume `savesquirrel-target`.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
img="${IMAGE:-nxzoo-build}"
uid="$(id -u):$(id -g)"
tc='/opt/devkitpro/devkitA64'
mkdir -p "$here/build"

echo "== core (aarch64-nintendo-switch-freestanding)"
docker run --rm -v "$root":/src -v nxzoo-cargo:/opt/cargo/registry -v savesquirrel-target:/tmp/target \
  -e CARGO_TARGET_DIR=/tmp/target -w /src/core "$img" bash -c "
    set -e
    cargo build --release -Zbuild-std=core,alloc --target aarch64-nintendo-switch-freestanding
    cp /tmp/target/aarch64-nintendo-switch-freestanding/release/libsavesync_core.a /src/switch/build/libsavesync_core.a
    chown $uid /src/switch/build/libsavesync_core.a /src/core/Cargo.lock 2>/dev/null || true"

dk=(docker run --rm --user "$uid" -e HOME=/tmp -e DEVKITA64="$tc" -e PATH="$tc/bin:/opt/devkitpro/tools/bin:/usr/bin:/bin" \
    -v "$root":/src "$img")

echo "== sysmodule"
"${dk[@]}" make -C /src/switch/sysmodule -j4

if [ -f "$here/overlay/Makefile" ]; then
  echo "== overlay"
  # mounted at /src like the overlay's own build (its dependency files record that path); not fatal here
  docker run --rm --user "$uid" -e HOME=/tmp -e DEVKITA64="$tc" -e PATH="$tc/bin:/opt/devkitpro/tools/bin:/usr/bin:/bin" \
    -v "$here/overlay":/src -w /src "$img" make -j4 || echo "WARNING: overlay build failed; out/ will lack the .ovl"
fi

echo "== out/"
out="$here/out"
rm -rf "$out"
d="$out/atmosphere/contents/420000000000535A"
mkdir -p "$d/flags" "$out/switch/.overlays" "$out/config/SaveSquirrel"
cp "$here/sysmodule/SaveSquirrel.nsp" "$d/exefs.nsp"
: > "$d/flags/boot2.flag"
cp "$here/sysmodule/toolbox.json" "$d/toolbox.json"
cp "$here/sysmodule/config.ini.example" "$out/config/SaveSquirrel/config.ini.example"
if ls "$here"/overlay/*.ovl >/dev/null 2>&1; then
  cp "$here"/overlay/*.ovl "$out/switch/.overlays/SaveSquirrel.ovl"
else
  echo "(no overlay .ovl found; skipped)"
fi
( cd "$out" && find . -type f | sort | while read -r f; do printf '%8d  %s\n' "$(wc -c < "$f")" "$f"; done )
