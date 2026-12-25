#!/usr/bin/env bash
# x_fr6_a_plain_file_is_the_hosts_file_and_in_memory_once: runs a kernel whose first program uses files of
# hosted_data mounted with `plain` (dsx/kernel/linux/tests/plain.c), and looks at the host's files after it.
#
#   plain.sh <kernel out> <folder to make> <the kernel's program, after what limits its time>...
#
# DATA_KEY is the key of the data's disk.
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
shared=$2
shift 2

rm -rf "$shared"
mkdir -p "$shared/plain"
cp "$out/disk.erofs" "$out/data.img" "$shared/"
head -c 4194304 /dev/zero > "$shared/spare.img"
status=0
# Two disks grow: the word is there once for each.
printf '%s' "$DATA_KEY" | "$@" --orders --disk-key data --folder "shared=$shared" --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/plain hosted_disk=system=shared/disk.erofs hosted_disk_writable=spare=shared/spare.img hosted_disk_writable=data=shared/data.img hosted_disk_grows=data hosted_disk_grows=spare" > "$shared.txt" 2>&1 || status=$?
cat "$shared.txt"
echo "the kernel's program ended with $status (124: it was still running when its time was up)"
if [ "$status" -ne 0 ] || ! grep -qaF "plain: files of the host held what plain files do" "$shared.txt"; then
  echo "plain files are not what an ext4's are" >&2
  exit 1
fi
word=$(grep -rlaxF "what a plain file holds is the host's to read" "$shared/plain") || word=
if [ -z "$word" ] || [ "$(wc -c < "$word")" -ne 46 ]; then
  echo "the host has no file of its own with just what the guest wrote" >&2
  exit 1
fi
# An empty file has no file of the host's.
count=$(find "$shared/plain" -type f | wc -l)
if [ "$count" -gt 100 ]; then
  echo "the host has $count files for the few that hold something" >&2
  exit 1
fi
