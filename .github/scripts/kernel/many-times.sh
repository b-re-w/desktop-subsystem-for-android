#!/usr/bin/env bash
# Runs the kernel's first program again and again, and counts what went wrong: for a failure that shows only
# now and then.
#
#   many-times.sh <kernel out> <how often> <a folder to make>
#
# Run from the dsx/ of the commit in question, with its programs in target/release: linux-guest.sh there does
# each run, and first-program.sh there says whether it is right. It ends well when every run did.
set -uo pipefail
out=$1
often=$2
said=$3
run=$PWD/../.github/scripts/kernel/linux-guest.sh
mkdir -p "$said"
failed=0
for at in $(seq "$often"); do
  if bash "$run" first "$out" > "$said/$at.txt" 2>&1; then
    rm "$said/$at.txt"
  else
    failed=$((failed + 1))
    echo "== run $at failed"
    grep -a -E "traced: (a|one|the) |cannot run a thread|ended by itself|did not take its registers|as it could not|: (there are no addresses|it did not begin|it has not taken)|exitcode=" "$said/$at.txt" |
      grep -a -v "exitcode=0x00000700" | sort | uniq -c | head -n 12 || true
    tail -n 2 "$said/$at.txt"
  fi
done
echo "${COMMIT:-this commit}: $failed of $often runs failed" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
[ "$failed" -eq 0 ]
