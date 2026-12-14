#!/usr/bin/env bash
# Fetches the kernel's source at the pinned revision, puts this folder's architecture into
# it, and builds as far as the stage asked for:
#
#   build.sh config    the configuration (tinyconfig for this architecture)
#   build.sh prepare   also the headers every file is compiled against
#   build.sh vmlinux   also the kernel itself
#
# DSX_KERNEL_SRC names a checkout to use as it is (nothing is fetched, and only arch/hosted
# in it is replaced). DSX_KERNEL_OUT names the output folder.
set -euo pipefail

stage="${1:-vmlinux}"
case "$stage" in
    config | prepare | vmlinux) ;;
    *)
        echo "usage: build.sh [config|prepare|vmlinux]" >&2
        exit 2
        ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
revision="$(grep -v '^#' "$here/revision" | tr -d '[:space:]')"
work="$repo/.scratch/kernel-core/$revision"
src="${DSX_KERNEL_SRC:-$work/src}"
out="${DSX_KERNEL_OUT:-$work/out}"

if [[ -z "${DSX_KERNEL_SRC:-}" && ! -e "$src/Makefile" ]]; then
    echo "fetching $revision into $src" >&2
    mkdir -p "$src"
    git -C "$src" init -q
    git -C "$src" fetch -q --depth 1 https://android.googlesource.com/kernel/common "$revision"
    git -C "$src" checkout -q FETCH_HEAD
fi

rm -rf "$src/arch/hosted"
cp -r "$here/arch/hosted" "$src/arch/hosted"

mkdir -p "$out"
# The kernel's own list of compiler targets does not know this architecture, so the target is
# named here: with LLVM the prefix is only read for its target, and no tool of that name runs.
flags=(-C "$src" "O=$out" ARCH=hosted LLVM=1 CROSS_COMPILE=x86_64-linux-gnu- "-j$(nproc)")
make -s "${flags[@]}" tinyconfig
echo "configured: $out/.config" >&2
[[ "$stage" == config ]] && exit 0

make -s "${flags[@]}" prepare
[[ "$stage" == prepare ]] && exit 0

make -s "${flags[@]}" vmlinux
echo "built: $out/vmlinux" >&2
