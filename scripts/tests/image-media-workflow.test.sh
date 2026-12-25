#!/usr/bin/env bash
# The image CI builds the media probe, an ordinary app, and runs it on the booted image with
# SELinux enforcing: it must play sound and run codecs in its own process.
set -euo pipefail

workflow="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/test-image.yml"
grep -Fq 'bash subsystems/dsa/guest/media-probe/build.sh .scratch/media-probe' "$workflow"
grep -Fq 'name: guest-media-probe' "$workflow"
grep -Fq 'DSA_MEDIA_PROBE="$GITHUB_WORKSPACE/.scratch/media-probe/dsa-media-probe.apk"' "$workflow"
grep -Fq 'check media pr4_an_app_plays_sound_and_decodes_h264_and_aac_with_selinux_enforcing' \
  "$(dirname "$workflow")/../scripts/kernel-boot/check-android.sh"
# The runner has no GPU, so the kernel's program has a decoder of its own for the check.
grep -Fq 'dsx-process/pattern-video' "$workflow"
grep -Eq -- '--test media( --test [a-z_]+)* --no-run' "$workflow"
# The image waits for the job that builds the agent and the media probe, among others.
grep -Eq 'needs: \[guest-programs, agent(, [a-z-]+)*\]' "$workflow"
grep -Fq 'name: Build the guest agent and the media probe' "$workflow"
echo "image media workflow: ok"
