#!/usr/bin/env bash
# The image CI makes the booted image with the default ARM translator and checks, with
# SELinux enforcing, that it and a user's Google apps are laid over the system: an image whose
# policy refused both mounts at every boot passed every other check.
set -euo pipefail

workflow="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/test-image.yml"
grep -Fq 'name: Download the default ARM translator' "$workflow"
grep -Fq 'echo "args=--arm-translation .scratch/arm-translation" >> "$GITHUB_OUTPUT"' "$workflow"
# The translator is the one this commit's lock and patches make, from the Translator build, as a
# release takes it. The booted image once carried the newest release's translator instead,
# built before a fix to the translator's SHA-512 instructions, so the check kept failing on a
# fault this commit had already fixed.
grep -Fq '.github/scripts/translator/download-package.sh "android${{ matrix.android }}" .scratch/arm-translation' "$workflow"
download="$(cd "$(dirname "$0")/../.." && pwd)/.github/scripts/translator/download-package.sh"
grep -Fq 'subsystems/dsa/guest/arm-translation/digitalis_lock.py" version "$android"' "$download"
grep -Fq 'ci/download-prebuilt.sh" translator.yml "$name" "$folder"' "$download"
if grep -Fq 'arm-translation.zip -D' "$workflow"; then
  echo "the image test takes a released translator, not the one this commit's lock and patches make" >&2
  exit 1
fi
grep -Fq 'args+=(${{ steps.translator.outputs.args }})' "$workflow"
grep -Fq -- '--test overlays --no-run' "$workflow"
checks="$(cd "$(dirname "$0")/../.." && pwd)/.github/scripts/kernel-boot/check-android.sh"
grep -Fq 'check overlays fr25_the_translation_package_is_laid_over_the_first_start' "$checks"
grep -Fq 'check overlays fr25_fr32_the_google_apps_are_laid_over_the_next_start' "$checks"
grep -Fq '"subsystems/dsa/host/platform/linux/tests/overlays.rs"' "$workflow"
# The check starts an ARM app through the translator: a translator whose files were all in
# place aborted every ARM app as it started, and only an app's start showed it.
grep -Fq 'run: bash subsystems/dsa/guest/arm-probe/build.sh .scratch/arm-probe' "$workflow"
grep -Fq 'name: guest-arm-probe' "$workflow"
grep -Fq 'export DSA_ARM_PROBE="$GITHUB_WORKSPACE/.scratch/arm-probe/dsa-arm-probe.apk"' "$workflow"
grep -Fq '"subsystems/dsa/guest/arm-probe/**"' "$workflow"
# The check installs an app named as Play services, because the small Google apps build holds
# no Play services that installs, and sees the agent keep its unused services off.
grep -Fq 'run: bash subsystems/dsa/guest/gms-probe/build.sh .scratch/gms-probe' "$workflow"
grep -Fq 'name: guest-gms-probe' "$workflow"
grep -Fq 'export DSA_GMS_PROBE="$GITHUB_WORKSPACE/.scratch/gms-probe/dsa-gms-probe.apk"' "$workflow"
grep -Fq '"subsystems/dsa/guest/gms-probe/**"' "$workflow"
# The translator is downloaded before the image's inputs are named and the image is made, so
# the image carries it and its cache entry names it.
download=$(grep -n 'name: Download the default ARM translator' "$workflow" | head -1 | cut -d: -f1)
inputs=$(grep -n "name: Name the image's inputs" "$workflow" | head -1 | cut -d: -f1)
make=$(grep -n 'name: Make the image' "$workflow" | head -1 | cut -d: -f1)
test "$download" -lt "$inputs"
test "$inputs" -lt "$make"
grep -Fq '[[ -d .scratch/arm-translation ]] && programs+=(.scratch/arm-translation)' "$workflow"
# The idle time and the memory with LiteGapps' own build are measured in the start that has it,
# and their reports go to the job's page with the resize check's.
grep -Fq 'check overlays nfr1_litegapps_own_build_is_installed_for_the_measurements' "$checks"
grep -Fq 'check overlays nfr3_the_idle_time_with_google_apps_is_measured_on_the_booted_image' "$checks"
grep -Fq 'check overlays nfr1_the_memory_with_google_play_and_one_app_window_is_measured_on_the_booted_image' "$checks"
grep -Fq '{resize/resize,idle/idle-reclaim,memory/memory}.md' "$checks"
grep -Fq 'cat "$report" >> "${GITHUB_STEP_SUMMARY' "$checks"
grep -Fq '"subsystems/dsa/host/platform/linux/tests/idle_reclaim/**"' "$workflow"
grep -Fq '"subsystems/dsa/host/platform/linux/tests/memory_check/**"' "$workflow"
# The image job records the hash of the uncompressed system disk in image.json, which the host
# makes itself, and checks the host's copies of the file systems against erofs-utils.
grep -Fq 'dsa-release direct-mapped "$dir"' "$workflow"
grep -Fq 'dsa-release direct-mapped-partitions' "$workflow"
grep -Fq 'dsa-release direct-mapped "$dir"' "$(dirname "$workflow")/release-image.yml"
echo "image boot overlays workflow: ok"
