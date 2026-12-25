#!/usr/bin/env bash
# The image CI consumes the exact guest transport artifact that the graphics CI built.
set -euo pipefail

workflow="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/test-image.yml"
grep -Fq 'graphics_run:' "$workflow"
grep -Fq 'guest-gfxstream-hvsocket' "$workflow"
grep -Fq 'gh run download' "$workflow"
grep -Fq -- '--graphics-library' "$workflow"
# The booted image runs the Vulkan CTS subset and opens the OpenGL ES and Vulkan test apps in
# task windows, with the renderer on Lavapipe, and keeps each case's result.
grep -Fq 'name: Build the graphics test apps' "$workflow"
grep -Fq 'subsystems/dsa/graphics/verify/build-test-apps.sh' "$workflow"
# The job that runs the checks waits for the booted image and the test apps.
boot_needs="$(awk '/^  kernel-boot-linux:$/ { job = 1; next } job && /^  [a-z0-9-]+:$/ { exit }
  job && /^    needs: \[/ { print; exit }' "$workflow")"
for need in boot-image graphics-test-apps; do
  grep -Eq "[[ ]$need[],]" <<<"$boot_needs"
done
grep -Fq 'verify.py fetch-cts' "$workflow"
checks="$(cd "$(dirname "$0")/../.." && pwd)/.github/scripts/kernel-boot/check-android.sh"
grep -Fq 'check graphics pr3_the_cts_subset_and_a_gles_and_a_vulkan_app_render_in_task_windows_on_the_real_image' "$checks"
grep -Eq -- '--test graphics( --test [a-z_]+)* --no-run' "$workflow"
grep -Fq 'DSA_GRAPHICS_TEST_APPS=' "$workflow"
grep -Fq 'path: .scratch/kernel-boot/check-logs/' "$workflow"
