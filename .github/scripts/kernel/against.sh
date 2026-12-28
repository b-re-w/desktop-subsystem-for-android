#!/usr/bin/env bash
# Times what the kernel's answers cost a program with this commit and with another one, by turns on the
# same computer: two runners differ by more than two commits do.
#
#   against.sh <this one's kernel out> <the other's kernel out> <the other's dsx folder> <a folder to make>
#
# Run from dsx/. Both have the programs of the kernel's process and of guest processes in target/release.
# The program that times (tests/cost.c) and the test that keeps every processor busy are this commit's for
# both, so only what is timed differs. compare-costs.py says what came of it.
set -euo pipefail
export MSYS2_ARG_CONV_EXCL="rdinit="
ours=$1
theirs=$2
other=$3
said=$4
here=$(cd "$(dirname "$0")" && pwd)
rounds=6
mkdir -p "$said/files"

flags=(-O2 -ffreestanding -fno-stack-protector -nostdlib -static -fuse-ld=lld)
[ "$(uname -m)" != aarch64 ] || flags+=(-mno-outline-atomics)
clang "${flags[@]}" -o "$said/files/cost" kernel/linux/tests/cost.c
(cd "$said/files" && echo cost | cpio -o -H newc --quiet) > "$said/cost.cpio"

# one <this|other> <round>: every line of the table once.
one() {
  local out=$ours program=target/release/dsx-process-kernel
  if [ "$1" = other ]; then
    out=$theirs
    program=$other/target/release/dsx-process-kernel
  fi
  # The kernel takes one archive behind another.
  cat "$ours/first.cpio" "$said/cost.cpio" > "$said/first.cpio"
  # The program is the kernel's first one, so its end is the kernel's panic. It does a tenth of its rounds:
  # the whole table is more than its own clock lets it take on four processors that are all busy.
  timeout 180 "$program" --memory 1024 --first-files "$said/first.cpio" "$out/vmlinux" "rdinit=/cost -- check" \
    < /dev/null > "$said/$1-$2.txt" 2>&1 || true
  if ! grep -qa "cost: as large as an app: with a program run" "$said/$1-$2.txt"; then
    tail -n 40 "$said/$1-$2.txt"
    echo "the costs were not told to their end ($1, round $2)" >&2
    exit 1
  fi
}

# busy <this|other> <round>: the test that keeps the processors busy, which prints its lines.
busy() {
  local image=$ours program=$PWD/target/release/dsx-process-kernel
  if [ "$1" = other ]; then
    image=$theirs
    program=$other/target/release/dsx-process-kernel
  fi
  # A commit from before one of the test's calls has no line of it, and the rest is compared.
  DSX_TEST_KERNEL_IMAGE="$image/vmlinux" DSX_TEST_PROCESS_KERNEL="$program" \
    cargo test -q -p dsx-process --test guest_linux -- --ignored --exact --nocapture \
    nfr1_what_calls_faults_processes_and_threads_take_is_measured \
    > "$said/$1-busy-$2.txt" 2>&1 || tail -n 20 "$said/$1-busy-$2.txt"
}

for round in $(seq "$rounds"); do
  # Each is first as often as the other.
  if [ $((round % 2)) -eq 1 ]; then order="other this"; else order="this other"; fi
  for which in $order; do
    one "$which" "$round"
    [ "$round" -gt 2 ] || busy "$which" "$round"
  done
done
{
  python3 -I "$here/compare-costs.py" "$said"
  # Of the computer and this commit alone: what each way to hand a call over to another thread takes here.
  echo
  timeout 600 cargo test -q --release -p dsx-syscall --test hand_over_linux -- --ignored --nocapture --test-threads 1 \
    > "$said/hand-over.txt" 2>&1 || tail -n 20 "$said/hand-over.txt"
  # Which way the product's own calls went.
  grep -ah "^calls: a guest thread" "$said"/this-1.txt "$said"/other-1.txt | sort -u | sed 's/^/- /' || true
  sed -n 's/^.*way: \(.*\)$/- \1/p' "$said/hand-over.txt"
} | tee "$said/compared.txt"
