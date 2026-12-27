#!/usr/bin/env bash
# astray-folio.sh "<timeout command>" <dsx-process-kernel> <kernel that tests itself>: in memory
# that begins at a wrong place, the kernel's test of reads into folios (mm/folio_test.c) fails,
# for the folios that do not begin at a multiple of their size there and in every page of them.
#
# The host puts the memory at any multiple of 64 KiB (astray-image.sh). Half of them are an odd
# multiple, where folios from 128 KiB on are read wrong; that is the place looked for first. The
# others have to fail too, from a larger folio on, so whichever comes proves the test. Only one in
# 512 (on Windows) is right by chance.
set -u
timed=$1
start=$2
kernel=$3
folder="${RUNNER_TEMP:-.}"
said="$folder/astray-folio.txt"
bash "$(dirname "$0")/astray-image.sh" "$kernel" "$folder/astray-tests" || exit 1

# Says whether the test failed as it has to in the start that "$said" is of.
failed_rightly() {
  local lines order at wrong pages first="" last="" count=0
  if grep -aq "hosted_folio: PASSED" "$said"; then
    echo "the blocks were in their pages, though the memory begins at a wrong place" >&2
    return 1
  fi
  lines=$(grep -a "hosted_folio: order" "$said" \
    | sed -n 's/.*order \([0-9]*\) at \(0x\)\{0,1\}\([0-9a-f]*\): \(-\{0,1\}[0-9]*\) of \([0-9]*\) pages wrong.*/\1 \3 \4 \5/p')
  while read -r order at wrong pages; do
    [ -n "$order" ] || continue
    if [ "$wrong" != "$pages" ] || (((0x$at & ((4096 << order) - 1)) == 0)); then
      echo "order $order at $at: $wrong of $pages pages are wrong, which is not its place's doing" >&2
      return 1
    fi
    [ -n "$first" ] || first=$order
    last=$order
    place=$((0x$at & ((4096 << order) - 1)))
    count=$((count + 1))
  done <<< "$lines"
  if [ -z "$first" ] || [ "$count" != $((last - first + 1)) ]; then
    echo "the test did not say which sizes of folio were read wrong" >&2
    return 1
  fi
  # The smallest folio read wrong is the first one the place is no multiple of.
  if ((place % (4096 << (first - 1)) != 0)); then
    echo "folios of order $((first - 1)) were read right at $place bytes past their place" >&2
    return 1
  fi
  if ! grep -aq "hosted_folio: FAILED: $count of $((last + 1)) sizes of folio read wrong" "$said"; then
    echo "the test did not end with what it found" >&2
    return 1
  fi
  smallest=$first
}

place=0
smallest=""
for try in 1 2 3 4 5 6 7 8; do
  # Nothing of the other tests is run: they are not about where the memory begins.
  $timed "$start" --memory 1024 "$folder/astray-tests" "rdinit=/none hosted_folio.astray bpf_test.test_suite=none test_vmalloc.nr_threads=1 test_vmalloc.run_test_mask=0 cryptomgr.notests=1" < /dev/null > "$said" 2>&1
  if ! grep -aq "hosted: the kernel's memory does not begin at a multiple of its largest block" "$said"; then
    continue
  fi
  if ! failed_rightly; then
    grep -a "hosted_folio" "$said" || tail -n 24 "$said"
    rm -f "$folder/astray-tests"
    exit 1
  fi
  echo "try $try: the memory begins $((place / 1024)) KiB past its place, and folios from $((4 << smallest)) KiB on were read wrong"
  if [ "$smallest" = 5 ]; then
    break
  fi
done
rm -f "$folder/astray-tests"
if [ -z "$smallest" ]; then
  tail -n 24 "$said"
  echo "the kernel never started in memory that begins at a wrong place" >&2
  exit 1
fi
