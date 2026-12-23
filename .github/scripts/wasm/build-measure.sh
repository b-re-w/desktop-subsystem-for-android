#!/usr/bin/env bash
# Builds what the WebAssembly measurements run (dsx/process/tests/wasm/). The tools are
# fetched here at fixed versions and only used to measure: nothing of them ships.
#
#   build-measure.sh arm64 <out>   on an arm64 machine: the arm64 programs, their run on that
#                                  machine, and their translation to WebAssembly by elfconv,
#                                  as it is and with a page table's check before each access
#   build-measure.sh x64 <out>     the same programs for x86-64 and, from source, WebAssembly
#
# CoreMark is built from its unchanged sources. The compilers do not turn loops into vector
# code, on either processor, so that every way runs the same work.
set -euo pipefail

part="${1:?arm64 or x64}"
out="$(mkdir -p "${2:?the folder for the result}" && cd "$2" && pwd)"
root="$(cd "$(dirname "$0")/../../.." && pwd)"
here="$root/dsx/process/tests/wasm"
work="$root/.scratch/wasm-measure"
mkdir -p "$work"

COREMARK=96a71e474305e2ba177bcc5427a46f5429582bc8
COREMARK_SHA256=ea88c9859f58d4831784b2523a7cde7b4706b7024d8605a7adeae0867bcef240
ELFCONV=1.0.0
ELFCONV_SHA256=658dc72f99ce30847ee42fa61cd53234bbce02cc6dcc2afea8a0f4407c3d769e
WASI_SDK_SHA256_arm64=ae6c1417ea161e54bc54c0a168976af57a0c6e53078857886057a71a0d928646
WASI_SDK_SHA256_x86_64=c6c38aab56e5de88adf6c1ebc9c3ae8da72f88ec2b656fb024eda8d4167a0bc5

# fetch <address> <sha256> <folder>: unpacks an archive whose contents are the expected ones.
fetch() {
  [ -d "$work/$3" ] && return
  curl -fsSL --retry 5 -o "$work/$3.tar.gz" "$1"
  echo "$2  $work/$3.tar.gz" | sha256sum -c -
  mkdir -p "$work/$3.new"
  tar -xzf "$work/$3.tar.gz" -C "$work/$3.new" --strip-components=1
  mv "$work/$3.new" "$work/$3"
}

fetch "https://codeload.github.com/eembc/coremark/tar.gz/$COREMARK" "$COREMARK_SHA256" coremark
coremark=("$work"/coremark/core_{list_join,main,matrix,state,util}.c "$work/coremark/posix/core_portme.c"
  -I"$work/coremark" -I"$work/coremark/posix" -DPERFORMANCE_RUN=1 -DITERATIONS=0)

wasi_sdk() {
  local arch="$1" sum="WASI_SDK_SHA256_$1"
  fetch "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-24/wasi-sdk-24.0-$arch-linux.tar.gz" "${!sum}" wasi-sdk
  wasi="$work/wasi-sdk"
}

case "$part" in
  arm64)
    wasi_sdk arm64
    fetch "https://github.com/yomaytk/elfconv/releases/download/v$ELFCONV/elfconv-v$ELFCONV-linux-aarch64.tar.gz" "$ELFCONV_SHA256" elfconv
    flags=(-O2 -fno-tree-vectorize -static)
    gcc "${flags[@]}" -o "$out/work.arm64" "$here/work.c"
    gcc "${flags[@]}" -DFLAGS_STR='"-O2 -fno-tree-vectorize -static"' -o "$out/coremark.arm64" "${coremark[@]}"
    {
      "$out/work.arm64" 5
      "$out/coremark.arm64" 0x0 0x0 0x66 0 7 1 2000
    } | tee "$out/native.arm64.txt"

    emulated=(-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN)
    "$wasi/bin/clang" -O2 -c "$here/table.c" -o "$work/table.o"
    "$wasi/bin/clang" -O2 -fno-builtin -c "$here/arena.c" -o "$work/arena.o"
    link() { # link <program> <translated code> [more objects]
      "$wasi/bin/clang++" -O3 -fno-exceptions "${emulated[@]}" -Wl,--wrap=memset -o "$1" \
        -L"$work/elfconv/lib" "${@:2}" "$work/arena.o" -lelfconvwasi \
        -lwasi-emulated-process-clocks -lwasi-emulated-mman -lwasi-emulated-signal
    }
    for program in work coremark; do
      code="$work/$program.bc"
      (cd "$work/elfconv" && ./bin/elflift --arch aarch64 --bc_out "$code" \
        --target_elf "$out/$program.arm64" --bitcode_path ./bitcode --target_arch "$(uname -p)" \
        --float_exception 0 --norm_mode 1 --fork_emulation 0)
      link "$out/$program.translated.wasm" "$code"
      llvm-dis-16 "$code" -o "$work/$program.ll"
      python3 "$here/table_check.py" "$work/$program.ll" "$work/$program.checked.ll" | tee "$out/$program.checked.txt"
      link "$out/$program.checked.wasm" "$work/$program.checked.ll" "$work/table.o"
    done
    ;;
  x64)
    wasi_sdk x86_64
    flags=(-O2 -fno-vectorize -fno-slp-vectorize)
    note=(-DFLAGS_STR='"-O2 -fno-vectorize -fno-slp-vectorize"')
    clang "${flags[@]}" -static -o "$out/work.x64" "$here/work.c"
    clang "${flags[@]}" -static "${note[@]}" -o "$out/coremark.x64" "${coremark[@]}"
    "$wasi/bin/clang" "${flags[@]}" -o "$out/work.wasm" "$here/work.c"
    "$wasi/bin/clang" "${flags[@]}" "${note[@]}" -o "$out/coremark.wasm" "${coremark[@]}"
    bare=(--target=wasm32-unknown-unknown -O2 -ffreestanding -nostdlib -Wl,--no-entry)
    "$wasi/bin/clang" "${bare[@]}" -mtail-call -o "$out/chain.wasm" "$here/chain.c"
    "$wasi/bin/clang" "${bare[@]}" -o "$out/probe.wasm" "$here/probe.c"
    ;;
  *)
    echo "build-measure.sh: no part $part" >&2
    exit 2
    ;;
esac
ls -l "$out"
