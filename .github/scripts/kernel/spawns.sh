#!/usr/bin/env bash
# x_fr33_thousands_of_children_begin_and_end_as_any_other: runs a kernel whose first program starts children
# one after another (dsx/kernel/linux/tests/spawns.c), to find what goes wrong once in many of them.
#
#   spawns.sh <kernel out> <file for what it says> <the kernel's program, after what limits its time>...
#
# The kernel's program and that of its guest processes are built with the feature settle-dump: they say
# then what became of a thread before it failed, and which page faults of a program came late and were
# dropped, which a run that passes had too. How many of those there were goes into the summary of the
# workflow's run.
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
said=$2
shift 2

status=0
"$@" --orders --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/spawns" < /dev/null > "$said" 2>&1 || status=$?
echo "the kernel's program ended with $status (124: it was still running when its time was up)"
# Each process says much of itself as it ends, so only what counts is shown: how far it came, what
# came late with a thread's last ways, and the end of all.
grep -aE "spawns: |cannot run|cannot leave|Kernel panic" "$said" || true
late=$(grep -ac "a page fault of a program's came late" "$said" || true)
if [ "$late" -gt 0 ]; then
  echo "== the first that came late"
  grep -a -m 3 -A 33 "a page fault of a program's came late" "$said"
fi
rounds=$(sed -n 's/.*spawns: \([0-9]*\) rounds in .*/\1/p' "$said" | tail -n 1)
took=$(sed -n 's/.*spawns: [0-9]* rounds in \([0-9]*\) ms.*/\1/p' "$said" | tail -n 1)
result="children one after another: ${rounds:-0} rounds of two in ${took:-0} ms, $late page faults that came late and were dropped, ended with $status"
echo "$result"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "$result" >> "$GITHUB_STEP_SUMMARY"
fi
if [ "$status" -ne 0 ] || ! grep -qaF "spawns: each child began and ended as any other" "$said"; then
  echo "== the end of what it said"
  tail -n 150 "$said"
  echo "a child did not begin or end as any other" >&2
  exit 1
fi
bash "$(dirname "$0")/stands-still.sh" "$said"
