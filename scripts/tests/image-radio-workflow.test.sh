#!/usr/bin/env bash
# The image CI builds DSA's radio HAL, checks it starts on the image, and installs it.
set -euo pipefail

workflow="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/test-image.yml"
grep -Fq 'subsystems/dsa/guest/radio/build.sh' "$workflow"
grep -Fq 'guest-radio-hal' "$workflow"
grep -Fq -- '--radio-hal .scratch/radio-hal/dsa-radio' "$workflow"

# A released image is made the same way.
release="$(dirname "$workflow")/release-image.yml"
grep -Fq 'subsystems/dsa/guest/radio/build.sh' "$release"
grep -Fq 'guest-radio-hal' "$release"
grep -Fq -- '--radio-hal .scratch/radio-hal/dsa-radio' "$release"
