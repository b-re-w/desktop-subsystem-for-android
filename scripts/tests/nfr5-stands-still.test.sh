#!/usr/bin/env bash
# A processor of the kernel that stands still is told of in one line, after which the process it waits
# for is ended. Every check that runs the kernel fails on that line, or the end of the process
# would hide a fault of the kernel's side: the line and the checks have to say the same words.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
scripts="$root/.github/scripts"
check="$scripts/kernel/stands-still.sh"
line="hosted: a processor stands still:"

grep -Fq "\"$line " "$root/dsx/kernel/start.rs" || { echo "the kernel's process says something else"; exit 1; }
for boot in boot-android.ps1 boot-android.sh check-android.sh; do
  grep -Fq "'$line'" "$scripts/kernel-boot/$boot" || { echo "$boot does not look for the line"; exit 1; }
done
for test in guest_linux exec_linux guest_macos; do
  grep -Fq "\"$line\"" "$root/dsx/process/tests/$test.rs" || { echo "$test does not look for the line"; exit 1; }
done

folder="$(mktemp -d)"
trap 'rm -rf "$folder"' EXIT
echo "init: a guest program runs" > "$folder/good"
echo "[ 1.0] cut offhosted: a processor stands still: 1 waits 21 s" > "$folder/bad"
bash "$check" "$folder/good"
if bash "$check" "$folder/good" "$folder/bad" > /dev/null 2>&1; then
  echo "a run whose processor stood still passes"
  exit 1
fi

# Each output of a kernel in the workflow and in the scripts it shares is looked at.
workflow="$root/.github/workflows/test-kernel-core.yml"
said() { grep -oE '"\$RUNNER_TEMP/(kernel|init|off|tests|binder|full-[0-9]|near-[0-9])\.txt" 2>&1|tee "\$RUNNER_TEMP/(full|near)-[0-9]\.txt"' "$workflow" | wc -l; }
looked="$(grep -oE 'stands-still\.sh.*' "$workflow" | grep -oE '\.txt"|\[[0-9]+\]' | wc -l)"
[ "$(said)" -eq 15 ] || { echo "the workflow runs the kernel $(said) times by itself and not 15: look at each"; exit 1; }
[ "$looked" -eq 11 ] || { echo "the workflow looks at $looked outputs and not at 11"; exit 1; }
[ "$(grep -c 'stands-still.sh' "$scripts/kernel/enter.sh")" -eq 3 ]
[ "$(grep -c 'stands-still.sh' "$scripts/kernel/first-program.sh")" -eq 1 ]
[ "$(grep -c 'stands-still.sh' "$scripts/kernel/linux-guest.sh")" -eq 2 ]
[ "$(grep -c 'stands-still.sh' "$scripts/kernel/clean-end.sh")" -eq 1 ]
[ "$(grep -c 'stands-still.sh' "$scripts/kernel/mounts.sh")" -eq 1 ]
echo "a processor that stands still fails each check: ok"
