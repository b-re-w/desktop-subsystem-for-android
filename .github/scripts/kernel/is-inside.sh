#!/usr/bin/env bash
# is-inside.sh <what a kernel said> [<how it was run>]...: a kernel that was to run its code in its programs'
# compartments (--kernel-inside) did. It stays out of them when its locks spin, when its host has no way in,
# or when a thread's processor has none, and each says so in the same words. What is tested then is what
# every other run tests.
set -eu
said=$1
shift
case " $* " in
*" --kernel-inside "*) ;;
*) exit 0 ;;
esac
if grep -a -F "stays out of the compartments" "$said"; then
  echo "the kernel's code did not run in the programs' compartments, so nothing of that was tested" >&2
  exit 1
fi
