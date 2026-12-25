#!/usr/bin/env bash
# Builds gfxstream's host renderer for the Linux host, for CI: the static library dsa-gfx links,
# with its link list, in the folder DSX_GFX_BACKEND_DIR then names for the cargo command:
#
#   build-linux-renderer.sh <out folder>
#
# A cache of that folder, keyed on the pinned revisions, the patches and the build scripts, skips
# the build when nothing changed.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
out="${1:?name the output folder}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

if [[ -f "$out/libdsx_gfx_backend.a" && -f "$out/dsx_gfx_backend.link" ]]; then
    echo "gfxstream's renderer is already built"
    ls -l "$out"
    exit 0
fi

"$root/.github/scripts/ci/apt-update.sh"
sudo apt-get install -y --no-install-recommends \
    git make gcc g++ clang pkg-config ninja-build cmake libvulkan-dev libdrm-dev \
    libwayland-dev wayland-protocols libx11-dev libxext-dev

bash "$root/dsx/hal/graphics/renderer/fetch.sh" "$root/.scratch"
bash "$root/dsx/hal/graphics/renderer/build.sh" "$root/.scratch" "$root/.scratch/build-host"
install -m 0644 "$root/.scratch/build-host/dist/lib/libdsx_gfx_backend.a" \
    "$root/.scratch/build-host/dist/lib/dsx_gfx_backend.link" "$out/"
