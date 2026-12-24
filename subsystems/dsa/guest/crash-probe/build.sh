#!/usr/bin/env bash
# Builds the program that crashes with many threads (crash_probe.c) for x86_64 or arm64 Android
# (DSA_GUEST_ARCH) with the NDK's clang, and puts the script that checks its tombstone beside it. A
# test's program only; nothing ships it.
#
#   subsystems/dsa/guest/crash-probe/build.sh <out dir>
#
# ANDROID_NDK_HOME names the NDK.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="$1"
case "${DSA_GUEST_ARCH:-x86_64}" in
    x86_64) target=x86_64-linux-android34 ;;
    arm64) target=aarch64-linux-android34 ;;
    *) echo "DSA_GUEST_ARCH must be x86_64 or arm64, not $DSA_GUEST_ARCH" >&2; exit 1 ;;
esac
clang="${ANDROID_NDK_HOME:-}/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"
if [[ ! -x "$clang" ]]; then
    echo "no NDK clang at $clang; set ANDROID_NDK_HOME" >&2
    exit 1
fi
mkdir -p "$out"
"$clang" --target="$target" -O1 -fPIE -pie -funwind-tables -Wall -Werror \
    -Wno-null-dereference -Wl,-z,max-page-size=16384 -o "$out/dsa-crash-probe" "$here/crash_probe.c"
cp "$here/tombstone.sh" "$out/"
