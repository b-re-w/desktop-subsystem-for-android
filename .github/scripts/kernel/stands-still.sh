#!/usr/bin/env bash
# stands-still.sh <what a kernel said>...: no processor of the kernel may have stood still for as long
# as the kernel's process then says (dsx/kernel/start.rs, `stands_still`). A while after that line the
# process it names is ended and the kernel goes on, so a run may pass all the same where the
# kernel's own side lost the process's word.
set -eu
if grep -a -F "hosted: a processor stands still:" "$@"; then
  echo "a processor of the kernel stood still, waiting for the process above" >&2
  exit 1
fi
