#!/usr/bin/env bash
# fr26_usb_device_is_used_like_a_host_program_uses_it and
# fr26_usb_device_is_held_only_while_the_app_has_it_open: runs a kernel whose first program uses a device on
# USB of the host's (dsx/kernel/linux/tests/usb.c). The kernel's program is one whose devices are played
# (cargo build -p dsx-process --bins --features played-serial), so none is needed.
#
#   usb.sh <kernel out> <file for what it says> <the kernel's program, after what limits its time>...
set -euo pipefail
# Git Bash on Windows makes a path of its own of what looks like one, and this one is the guest's.
export MSYS2_ARG_CONV_EXCL="rdinit="
out=$1
said=$2
shift 2

status=0
"$@" --memory 96 --first-files "$out/first.cpio" "$out/vmlinux" "rdinit=/usb" < /dev/null > "$said" 2>&1 || status=$?
cat "$said"
bash "$(dirname "$0")/stands-still.sh" "$said"
echo "the kernel's program ended with $status (124: it was still running when its time was up)"
if [ "$status" -ne 0 ] || ! grep -qaF "usb: the device was used as a program of the host uses it" "$said"; then
  echo "a device on USB of the host's is not the guest's as it should be" >&2
  exit 1
fi
