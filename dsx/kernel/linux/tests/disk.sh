#!/usr/bin/env bash
# Makes the disk that init.S mounts, and the first files it looks for:
#
#   disk.sh <the test program> <the disk to make> <the archive to make>
#
# An EROFS image as a guest's system has it for the host's pages to be its files': not
# compressed, and with the end of each file in a block of its own. It needs mkfs.erofs
# (erofs-utils), and cpio.
set -euo pipefail

files="$(mktemp -d)"
trap 'rm -rf "$files"' EXIT
cp "$1" "$files/init"
# Lines of eight bytes, each its own number: 80 pages of them.
seq -f '%07g' 0 40959 > "$files/numbers.txt"
rm -f "$2"
mkfs.erofs -b4096 -Enoinline_data -T0 --all-root "$2" "$files"

rm "$files"/*
printf 'from the host\n' > "$files/first.txt"
(cd "$files" && printf 'first.txt\n' | cpio --quiet -o -H newc -R 0:0) > "$3"
