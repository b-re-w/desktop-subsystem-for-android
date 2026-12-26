#!/usr/bin/env bash
# Makes the file that test.c includes and this folder does not have, for test.sh and for the
# kernel's compile check (scripts/kernel-toolchain.sh):
#
#   dsx/kernel/linux/tests/graphics_memory/prepare.sh <folder for it>
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:?a folder for what test.c includes}"
# The driver itself, without the kernel's headers: kernel.h has what it uses of them.
grep -v '^#include' "$here/../../arch/hosted/net/graphics_memory.c" > "$out/graphics_memory.body.c"
