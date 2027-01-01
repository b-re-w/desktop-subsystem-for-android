#!/usr/bin/env bash
# nfr1_an_ext4_nobody_can_write_has_no_thread_of_its_own: runs a kernel whose first program mounts ext4s on
# read-only loop devices and counts the kernel's threads for them (dsx/kernel/linux/tests/mounts.c). The same
# program adds disks to the running kernel and removes them (x_fr6_disks_come_and_go_while_the_kernel_runs), has
# several programs map one file of such a disk (x_fr33_a_file_that_programs_had_is_mapped_with_its_own_bytes), and
# reads and writes parts of a page past the kernel's cache (x_fr6_a_read_of_less_than_a_page_ends).
#
#   mounts.sh <kernel out> <folder to make> <the kernel's program, after what limits its time>...
#
# DATA_KEY is the key of the data's disk.
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
shared=$2
shift 2

rm -rf "$shared"
mkdir -p "$shared"
cp "$out/disk.erofs" "$out/data.img" "$shared/"
head -c 4194304 /dev/zero > "$shared/spare.img"
head -c 4194304 /dev/zero > "$shared/later.img"
status=0
printf '%s' "$DATA_KEY" | "$@" --orders --disk-key data --folder "shared=$shared" --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/mounts hosted_disk_later hosted_disk=system=shared/disk.erofs hosted_disk_writable=spare=shared/spare.img hosted_disk_writable=data=shared/data.img" > "$shared.txt" 2>&1 || status=$?
cat "$shared.txt"
bash "$(dirname "$0")/stands-still.sh" "$shared.txt"
echo "the kernel's program ended with $status (124: it was still running when its time was up)"
if [ "$status" -ne 0 ] || ! grep -qaF "mounts: an ext4 that nobody can write has no thread of its own" "$shared.txt"; then
  echo "an ext4 that nobody can write has a thread of its own, or could not be used" >&2
  exit 1
fi
if ! grep -qaF "mounts: an EROFS is mounted from a file, and from one of an overlayfs" "$shared.txt" ||
   grep -qa "keeps a copy of what is read of the files in the erofs of /[a-z]*/payload.erofs" "$shared.txt"; then
  echo "an EROFS could not be mounted from a file, or its pages are in memory twice" >&2
  exit 1
fi
if ! grep -qaF "mounts: disks come and go while the kernel runs" "$shared.txt"; then
  echo "a disk could not be added to the running kernel, or not removed from it" >&2
  exit 1
fi
if ! grep -qaF "mounts: each program that maps a file has the file's bytes" "$shared.txt"; then
  echo "a program that mapped a file which another had before did not get the file's bytes" >&2
  exit 1
fi
if ! grep -qaF "mounts: parts of a page are read and written as they are" "$shared.txt"; then
  echo "a part of a page was not read or written as it is, or the kernel did not come back from it" >&2
  exit 1
fi
