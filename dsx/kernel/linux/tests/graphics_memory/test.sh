#!/usr/bin/env bash
# Builds and runs the test of the hosted kernel's graphics memory device on the build machine, a
# 64-bit one with a C compiler that knows GNU C and with POSIX threads:
#
#   dsx/kernel/linux/tests/graphics_memory/test.sh <folder for what it builds>
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:?a folder for what the test builds}/hosted-graphics-memory"
mkdir -p "$out"
# The driver itself, without the kernel's headers: kernel.h has what it uses of them.
grep -v '^#include' "$here/../../arch/hosted/net/graphics_memory.c" > "$out/graphics_memory.body.c"
"${CC:-cc}" -std=gnu11 -O1 -g -Wall -Wextra -Werror -Wno-unused-function -Wno-unused-parameter \
    -Wno-sign-compare -Wno-missing-field-initializers -I"$here" -I"$out" "$here/test.c" -pthread \
    -o "$out/test"
"$out/test"
