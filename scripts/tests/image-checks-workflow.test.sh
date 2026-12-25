#!/usr/bin/env bash
# The image CI checks what an app and a user see of the Android 17 x86_64 image on the kernel
# process, every check against as few starts of Android as they allow, on the runner that booted it.
# Each check there is runs, one failure does not hide another, a check that skips or that no program
# has is a failure, and nothing waits a fixed time.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
workflow="$root/.github/workflows/test-image.yml"
checks="$root/.github/scripts/kernel-boot/check-android.sh"
session="$root/.github/scripts/kernel-boot/linux-session.sh"
tests="$root/subsystems/dsa/host/platform/linux/tests"
boot="$(sed -n '/^  kernel-boot-linux:$/,$p' "$workflow")"

# In the boot's own job, also when the boot failed, with the logs kept.
grep -Fq "CHECKED: \${{ matrix.android == '17' && matrix.arch == 'x86_64' }}" <<<"$boot"
grep -Fq 'bash .github/scripts/kernel-boot/check-android.sh' <<<"$boot"
grep -Fq "if: \${{ !cancelled() && env.CHECKED == 'true' && steps.boot.outcome != 'skipped' }}" <<<"$boot"
grep -Fq 'name: android-check-logs' <<<"$boot"
if grep -Eq '^  (boot-check|boot-checks|boot-kernel):$' "$workflow"; then
  echo "the image test boots a VM"
  exit 1
fi

# Every test that looks at an Android that runs is run once, by its own name.
wanted="$(cd "$tests" && for file in widgets system_screens media graphics resize dns disk overlays; do
  awk -v file="$file" '
    /^fn / { name = $2; sub(/\(.*/, "", name) }
    /^#\[test\]/ { test = 1; next }
    test && /^fn / { tested[name] = 1; test = 0 }
    /Booted::attach\(|with_probe\(|with_google_play\(|gapps_mirror\(\) else/ && tested[name] { print file, name }
  ' "$file.rs"
done | sort -u)"
run="$(sed -nE 's/^ *check ([a-z_]+) ([a-z0-9_]+)$/\1 \2/p' "$checks" | sort)"
[[ "$(wc -l <<<"$wanted")" -ge 18 ]] || { echo "too few checks were found in the tests: $wanted"; exit 1; }
diff <(echo "$wanted") <(echo "$run") || { echo "the checks that run are not the ones there are"; exit 1; }

# Three starts serve them all, and the service is the one the package installs.
[[ "$(grep -Ec '^    start_android [0-9]' "$checks")" -eq 3 ]] || { echo "Android does not start three times"; exit 1; }
grep -Fq 'source "$here/linux-session.sh"' "$checks"
grep -Fq 'install_dsa "$kernel" "$programs" "$image"' "$checks"
grep -Fq "test result: ok. 1 passed" "$checks"
grep -Fq "skipped: DSA_" "$checks"

# What they wait for is an event or a line of a log. The pace of a measurement is its own.
for file in "$checks" "$session"; do
  if grep -Eiq '^[^#]*(sleep [1-9]|SECONDS \+)' "$file"; then echo "$file looks again and again"; exit 1; fi
  if grep -Fq 'crosvm' "$file"; then echo "$file uses crosvm"; exit 1; fi
done
if grep -nE 'thread::sleep\(' "$tests"/{widgets,system_screens,media,graphics,resize,dns,disk,overlays}.rs \
    "$tests"/boot_check/*.rs | grep -vE 'sleep\((MEMORY_EVERY|MEMORY_SETTLE|STEP)'; then
  echo "a check waits a fixed time"
  exit 1
fi
echo "image checks workflow: ok"
