#!/usr/bin/env bash
# Builds crosvm and passt for CI (subsystems/dsa/host/platform/linux/crosvm/build.sh), in one
# folder, which the KVM test and the packages take:
#
#   build-vm-programs.sh <out folder>
#
# A cache of that folder, keyed on the pinned revisions and the build scripts, skips the
# build when nothing changed.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
out="${1:?name the output folder}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

if [[ -x "$out/crosvm" && -x "$out/passt" && -f "$out/crosvm-crates.txt" &&
      -f "$out/passt-source.tar.gz" ]]; then
    echo "the VM programs are already built"
    ls -l "$out"
    exit 0
fi

"$(dirname "${BASH_SOURCE[0]}")/../ci/apt-update.sh"
sudo apt-get install -y --no-install-recommends \
    git make gcc g++ clang libclang-dev pkg-config libcap-dev libwayland-dev \
    wayland-protocols libdrm-dev protobuf-compiler

bash "$root/subsystems/dsa/host/platform/linux/crosvm/build.sh" --out "$out"
