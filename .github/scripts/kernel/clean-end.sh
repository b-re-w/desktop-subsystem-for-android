#!/usr/bin/env bash
# fr2_what_no_program_synced_is_on_the_disk_when_the_host_has_the_kernel_end: runs the kernel three times
# on one disk of a guest's data (dsx/kernel/linux/tests/end.c). A guest that hangs has written a file and
# synced nothing: the host orders the kernel to write what it holds and end. The next kernel finds the
# file, with no journal to play back, and each says as it ends whether a file system is left to be written.
#
#   clean-end.sh <kernel out> <folder to make> <the kernel's program, after what limits its time>...
#
# DATA_KEY is the key of the data's disk.
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
shared=$2
shift 2
kernel=("$@")
here=$(cd "$(dirname "$0")" && pwd)

rm -rf "$shared"
mkdir -p "$shared/contents"
cp "$out/disk.erofs" "$out/data.img" "$out/data.cut" "$out/data.longer" "$out/data.broken" "$shared/"
head -c 4194304 /dev/zero > "$shared/spare.img"
bash "$here/first-program.sh" cut "$out" "$shared"

# run <output> <word for the program>, with the orders for the kernel on the input
run() {
  local said=$1 status=0
  # What comes in is the key, and then an order a line.
  "${kernel[@]}" --orders --disk-key data --folder "shared=$shared" --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/end hosted_disk=system=shared/disk.erofs hosted_disk_writable=spare=shared/spare.img hosted_disk_writable=data=shared/data.img $2" > "$said" 2>&1 || status=$?
  cat "$said"
  bash "$here/stands-still.sh" "$said"
  echo "the kernel's program ended with $status (124: it was still running when its time was up)"
  if [ "$status" -ne 0 ]; then
    echo "the kernel did not power off" >&2
    exit 1
  fi
}

# says <output> <line>, and never <output> <line>
says() {
  if ! grep -qaF "$2" "$1"; then
    echo "the kernel did not say: $2" >&2
    exit 1
  fi
}
never() {
  if grep -qaF "$2" "$1"; then
    echo "the kernel said: $2" >&2
    exit 1
  fi
}

waits="end: a file of /data was written and never synced"
clean="hosted: ended with every file system written"
left="hosted: ended with a file system to be written on"
replayed="recovery complete"

: > "$shared.1.txt"
{
  printf '%s' "$DATA_KEY"
  tries=0
  until grep -qaF "$waits" "$shared.1.txt" || [ "$tries" -ge 1200 ]; do
    sleep 0.1
    tries=$((tries + 1))
  done
  printf 'end\n'
} | run "$shared.1.txt" ""
says "$shared.1.txt" "$waits"
says "$shared.1.txt" "hosted: the host has the kernel write what it holds and end"
says "$shared.1.txt" "$clean"
never "$shared.1.txt" "$left"

printf '%s' "$DATA_KEY" | run "$shared.2.txt" "mounted"
says "$shared.2.txt" "end: what was never synced was there"
never "$shared.2.txt" "$replayed"
says "$shared.2.txt" "$left"
never "$shared.2.txt" "$clean"

# That one ended with its file systems mounted, so there is a journal now.
printf '%s' "$DATA_KEY" | run "$shared.3.txt" ""
says "$shared.3.txt" "$replayed"
says "$shared.3.txt" "end: what was never synced was there"
says "$shared.3.txt" "$clean"
never "$shared.3.txt" "$left"
echo "what no program synced was on the disk after the host had the kernel end"
