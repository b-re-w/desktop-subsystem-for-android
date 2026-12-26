#!/usr/bin/env bash
# Builds what the WebAssembly measurements run (dsx/process/tests/wasm/). The tools are
# fetched here at fixed versions and only used to measure: nothing of them ships.
#
#   build-measure.sh arm64 <out>   on an arm64 machine: the arm64 programs, their run on that
#                                  machine, and their translation to WebAssembly by elfconv,
#                                  as it is, with a page table's check before each access, and
#                                  each of them with calls through a pointer that need no search
#   build-measure.sh x64 <out>     the same programs for x86-64 and, from source, WebAssembly
#
# A program that cannot be built does not stop the others: missing.<part>.txt in <out> then has a
# line for it, the program's name and why, and the script fails when it has built the rest.
#
# CoreMark is built from its unchanged sources. The compilers do not turn loops into vector
# code, on either processor, so that every way runs the same work.
set -euo pipefail

part="${1:?arm64 or x64}"
out="$(mkdir -p "${2:?the folder for the result}" && cd "$2" && pwd)"
root="$(cd "$(dirname "$0")/../../.." && pwd)"
here="$root/dsx/process/tests/wasm"
work="$root/.scratch/wasm-measure"
missing="$out/missing.$part.txt"
mkdir -p "$work"
: > "$missing"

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

# attempt <programs> <command...>: runs the command, which stops at its first error. When it fails,
# the programs it was to build are missing, and the first error it printed says why.
attempt() {
  local programs="$1" log="$work/attempt.log" status program
  shift
  set +e
  (set -e; "$@") 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  set -e
  [ "$status" = 0 ] && return
  for program in $programs; do
    printf '%s\t%s\n' "$program" "$({ grep -i 'error' "$log" || tail -n 1 "$log"; } | head -n 1)" >> "$missing"
  done
}

attempt "" fetch "https://codeload.github.com/eembc/coremark/tar.gz/$COREMARK" "$COREMARK_SHA256" coremark
coremark=("$work"/coremark/core_{list_join,main,matrix,state,util}.c "$work/coremark/posix/core_portme.c"
  -I"$work/coremark" -I"$work/coremark/posix" -DPERFORMANCE_RUN=1 -DITERATIONS=0)

wasi_sdk() {
  local arch="$1" sum="WASI_SDK_SHA256_$1"
  fetch "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-24/wasi-sdk-24.0-$arch-linux.tar.gz" "${!sum}" wasi-sdk
}

build_arm64_native() {
  local flags=(-O2 -fno-tree-vectorize -static)
  gcc "${flags[@]}" -o "$out/work.arm64" "$here/work.c"
  gcc "${flags[@]}" -DFLAGS_STR='"-O2 -fno-tree-vectorize -static"' -o "$out/coremark.arm64" "${coremark[@]}"
}
run_arm64_native() {
  {
    "$out/work.arm64" 5
    "$out/coremark.arm64" 0x0 0x0 0x66 0 7 1 2000
  } > "$work/native.arm64.txt"
  cat "$work/native.arm64.txt"
  cp "$work/native.arm64.txt" "$out/native.arm64.txt"
}
prepare_elfconv() {
  wasi_sdk arm64
  fetch "https://github.com/yomaytk/elfconv/releases/download/v$ELFCONV/elfconv-v$ELFCONV-linux-aarch64.tar.gz" "$ELFCONV_SHA256" elfconv
  "$wasi/bin/clang" -O2 -c "$here/table.c" -o "$work/table.o"
  "$wasi/bin/clang" -O2 -c "$here/calls.c" -o "$work/calls.o"
  "$wasi/bin/clang" -O2 -fno-builtin -c "$here/arena.c" -o "$work/arena.o"
}
# link <program> <name> <translated code> [more objects]: the name is what the translated program
# is told its file is called. elfconv's library asks for it and does not have it itself.
link() {
  local emulated=(-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN)
  printf 'const char *ORG_ELF_NAME = "%s";\n' "$2" > "$work/name.c"
  "$wasi/bin/clang" -O2 -c "$work/name.c" -o "$work/name.o"
  "$wasi/bin/clang++" -O3 -fno-exceptions "${emulated[@]}" -Wl,--wrap=memset -o "$1" \
    -L"$work/elfconv/lib" "${@:3}" "$work/arena.o" "$work/name.o" -lelfconvwasi \
    -lwasi-emulated-process-clocks -lwasi-emulated-mman -lwasi-emulated-signal
}
# lift <program>: the program's arm64 code as LLVM's text, which every way of translating it begins
# from, so that they differ in nothing but what is added to it.
#
# Its blocks get names first. LLVM's reader of its own text (16 to 18) mixes up blocks that only have
# a number where an address of one stands before the function it is in: they all become one block.
# elfconv's tables of jump targets are such addresses, and a jump to a target that is not in them
# goes through the whole program's list instead and never returns.
lift() {
  [ -s "$work/$1.ll" ] && return
  cd "$work/elfconv"
  ./bin/elflift --arch aarch64 --bc_out "$work/$1.lifted" --target_elf "$out/$1.arm64" \
    --bitcode_path ./bitcode --target_arch "$(uname -p)" \
    --float_exception 0 --norm_mode 1 --fork_emulation 0
  opt-16 -passes=instnamer -S "$work/$1.lifted" -o "$work/$1.new.ll"
  same_targets "$work/$1.new.ll" "$work/$1.new.ll"
  mv "$work/$1.new.ll" "$work/$1.ll"
}
# same_targets <before> <after>: fails when the second one, read back, has other jump targets than the
# first one has as text.
same_targets() {
  llvm-as-16 "$2" -o "$work/read.bc"
  llvm-dis-16 "$work/read.bc" -o "$work/read.ll"
  grep blockaddress "$1" > "$work/targets.txt"
  if ! grep blockaddress "$work/read.ll" | cmp - "$work/targets.txt"; then
    echo "error: the jump targets of $2 are not the same when it is read back" >&2
    return 1
  fi
}
# Calls through a pointer go to calls.c instead of elfconv's search.
direct=-Wl,--wrap=__remill_function_call
translate() {
  lift "$1"
  link "$out/$1.translated.wasm" "$1" "$work/$1.ll"
  link "$out/$1.direct.wasm" "$1" "$work/$1.ll" "$work/calls.o" "$direct"
}
translate_checked() {
  lift "$1"
  python3 "$here/table_check.py" "$work/$1.ll" "$work/$1.checked.ll" > "$out/$1.checked.txt"
  cat "$out/$1.checked.txt"
  same_targets "$work/$1.ll" "$work/$1.checked.ll"
  link "$out/$1.checked.wasm" "$1" "$work/$1.checked.ll" "$work/table.o"
  link "$out/$1.checked-direct.wasm" "$1" "$work/$1.checked.ll" "$work/table.o" "$work/calls.o" "$direct"
}

flags=(-O2 -fno-vectorize -fno-slp-vectorize)
note=(-DFLAGS_STR='"-O2 -fno-vectorize -fno-slp-vectorize"')
build_x64_native() {
  clang "${flags[@]}" -static -o "$out/work.x64" "$here/work.c"
  clang "${flags[@]}" -static "${note[@]}" -o "$out/coremark.x64" "${coremark[@]}"
}
build_wake() {
  clang -O2 -static -pthread -o "$out/wake.x64" "$here/wake.c"
}
build_from_source() {
  "$wasi/bin/clang" "${flags[@]}" -o "$out/work.wasm" "$here/work.c"
  "$wasi/bin/clang" "${flags[@]}" "${note[@]}" -o "$out/coremark.wasm" "${coremark[@]}"
}
build_steps() {
  local bare=(--target=wasm32-unknown-unknown -O2 -ffreestanding -nostdlib -Wl,--no-entry)
  "$wasi/bin/clang" "${bare[@]}" -mtail-call -o "$out/chain.wasm" "$here/chain.c"
  "$wasi/bin/clang" "${bare[@]}" -o "$out/probe.wasm" "$here/probe.c"
}

wasi="$work/wasi-sdk"
case "$part" in
  arm64)
    attempt "work.arm64 coremark.arm64" build_arm64_native
    attempt native.arm64.txt run_arm64_native
    # A tool that could not be had fails every program that needs it, each of which says so.
    attempt "" prepare_elfconv
    for program in work coremark; do
      attempt "$program.translated.wasm $program.direct.wasm" translate "$program"
      attempt "$program.checked.wasm $program.checked-direct.wasm" translate_checked "$program"
    done
    ;;
  x64)
    attempt "work.x64 coremark.x64" build_x64_native
    attempt wake.x64 build_wake
    attempt "" wasi_sdk x86_64
    attempt "work.wasm coremark.wasm" build_from_source
    attempt "chain.wasm probe.wasm" build_steps
    ;;
  *)
    echo "build-measure.sh: no part $part" >&2
    exit 2
    ;;
esac
ls -l "$out"
if [ -s "$missing" ]; then
  echo "Not built:" >&2
  cat "$missing" >&2
  exit 1
fi
