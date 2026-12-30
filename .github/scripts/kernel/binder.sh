#!/usr/bin/env bash
# nfr4_programs_ask_each_other_through_binder: runs a kernel whose first program has two programs send each other
# requests through binder (dsx/kernel/linux/tests/binder.c), looks at what came, and says how long a request and
# its answer take. Once as it is, once with processors that sleep themselves (DSX_IDLE_CARRIED=off), where the
# kernel's process does the end of each call that slept, and once with a thread that rings the other program as it
# goes to sleep itself (DSX_RINGS_LATE=on).
#
#   binder.sh <kernel out> <file for what it says> <the kernel's program, after what limits its time>...
#
# The kernel has to have binder (CONFIG_ANDROID_BINDER_IPC, CONFIG_ANDROID_BINDERFS).
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
said=$2
shift 2

for how in "on off" "off off" "on on"; do
  read -r carried late <<< "$how"
  echo "threads sleep in their processors' places: $carried; they ring as they go to sleep: $late"
  status=0
  DSX_IDLE_CARRIED=$carried DSX_RINGS_LATE=$late "$@" --orders --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/binder" < /dev/null > "$said" 2>&1 || status=$?
  cat "$said"
  bash "$(dirname "$0")/stands-still.sh" "$said"
  echo "the kernel's program ended with $status (124: it was still running when its time was up)"
  if [ "$status" -ne 0 ] || ! grep -qaF "binder: all that was sent came as it was" "$said"; then
    echo "a request through binder did not come, or came as something else" >&2
    exit 1
  fi
done
