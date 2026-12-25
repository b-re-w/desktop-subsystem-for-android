#!/usr/bin/env bash
# The image a job boots is never kept in Cargo's target folder on a runner that restores the Rust
# build. On a cache that was not an exact match (any changed Cargo.toml), rust-cache cleans the
# target folder and deletes every file in it that Cargo did not make: the image folder was left
# empty, and every boot failed with "has neither system.vhdx nor disk.vhdx".
set -euo pipefail

workflow="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/test-image.yml"
job() { sed -n "/^  $1:\$/,/^  [a-z0-9-]*:\$/p" "$workflow"; }
boot="$(job kernel-boot-linux)"
test -n "$boot" && test -n "$(job image)"

# The boot takes the image outside the target folder and reads it from there.
grep -Fq 'path: .scratch/kernel-boot/image' <<<"$boot"
grep -Fq 'image="$(ls -d "$PWD"/.scratch/kernel-boot/image/*/ | head -1)"' <<<"$boot"
if grep -v '^ *#' <<<"$boot" | grep -Fq 'subsystems/dsa/target/image'; then
  echo "the boot reads the image from Cargo's target folder, which rust-cache cleans"
  exit 1
fi
# The job that makes an image there does not restore the Rust build.
if grep -Fq 'uses: Swatinem/rust-cache' <<<"$(job image)"; then
  echo "the image job restores the Rust build beside an image"
  exit 1
fi
echo "image boot check image folder: ok"
