#!/usr/bin/env bash
# x_nfr5_a_sequence_that_is_broken_off_begins_again: runs a kernel whose threads count for each processor without
# a lock, in sequences that begin again when the thread leaves its processor (dsx/kernel/linux/tests/sequences.c).
#
#   sequences.sh <kernel out> <file for what it says> <the kernel's program, after what limits its time>...
#
# Once with threads that sleep in the place of their processors, and once without (DSX_IDLE_CARRIED). The kernel has
# PROCESSORS processors, 4 if nothing is said.
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
said=$2
shift 2

for carried in off on; do
  echo "threads that sleep carry their processors: $carried"
  status=0
  DSX_IDLE_CARRIED=$carried "$@" --orders --memory 128 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/sequences maxcpus=${PROCESSORS:-4}" < /dev/null > "$said" 2>&1 || status=$?
  cat "$said"
  bash "$(dirname "$0")/stands-still.sh" "$said"
  echo "the kernel's program ended with $status (124: it was still running when its time was up)"
  if [ "$status" -ne 0 ] || ! grep -qaF "sequences: each one was whole or began again" "$said"; then
    echo "a sequence was not broken off as it should be, or a thread was told a wrong processor" >&2
    exit 1
  fi
done
