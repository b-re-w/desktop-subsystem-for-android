#!/usr/bin/env bash
# Two commits' programs are measured by turns on one computer: every resize of each is counted, with what the
# collections beside them took, and a turn that was not measured fails.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
compare="$root/.github/scripts/kernel-boot/compare-resizes.py"
logs="$(mktemp -d)"
trap 'rm -rf "$logs"' EXIT

echo "model name : a processor" > "$logs/cpu.txt"
for turn in 1 2; do
  for which in other this; do
    start="$logs/start-$turn-$which"
    mkdir -p "$start/round-1"
    long=$([[ "$which" == other ]] && echo 400 || echo 40)
    printf '| size | reported | queued | bounds | app | frame |\n| 864x1152 | 8 | 0 | 9 | 90 | 99 |\n| 672x1632 | %s | 0 | 9 | 90 | 99 |\n' \
      "$long" > "$start/round-1/a_check.txt"
    printf '2026-12-27 03:27:25.819   581   603 I system_server: Background young concurrent mark compact GC freed 3563KB AllocSpace bytes, 10(200KB) LOS objects, 18%% free, 17MB/21MB, paused 315us,33.609ms total 1.5s\n' \
      > "$start/guest.log"
    printf 'spent: pages copied for thread 0 (host 780): 2000 of its own, 0 of others, 1 moved in, 0 by the kernel, in 9 us, and 1 brought out, over 10 ms until 2 ms ago; the process applied 8000 changes in 70 passes in 200000 us\n' \
      > "$start/android-console.log"
  done
done
said="$(python3 -I "$compare" "$logs" 2 1)"
grep -Fq 'a processor' <<<"$said"
grep -Fq '| resizes | 4 | 4 |' <<<"$said"
grep -Fq '| 95th percentile, ms | 400 | 40 |' <<<"$said"
grep -Fq '| over 150 ms | 2 | 0 |' <<<"$said"
grep -Fq '| the longest of each round, ms | 400, 400 | 40, 40 |' <<<"$said"
grep -Fq '| median of them, ms | 1500 | 1500 |' <<<"$said"
grep -Fq '| the changes of each page, us | 100.0 | 100.0 |' <<<"$said"

rm "$logs/start-2-this/round-1/a_check.txt"
if said="$(python3 -I "$compare" "$logs" 2 1)"; then
  echo "a turn that was not measured passes"
  exit 1
fi
grep -Fq 'Not measured: turn 2 of this, round 1.' <<<"$said"

# The checks are as they were without a commit to measure against, and the other's programs are its own.
workflow="$root/.github/workflows/test-image.yml"
grep -Fq '${AGAINST:+--against .scratch/against/programs}' "$workflow"
grep -Fq 'ref: ${{ inputs.against }}' "$workflow"
echo "image against another commit: ok"
