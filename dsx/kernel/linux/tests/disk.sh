#!/usr/bin/env bash
# Makes the disk that init.S mounts, and the first files it looks for:
#
#   disk.sh <the test program> <the disk to make> <the archive to make> [<the data's disk> <its key>]
#
# An EROFS image as a guest's system has it for the host's pages to be its files': not
# compressed, with the end of each file in a block of its own, and with equal pages kept once
# (chunks of a page). Two of its files hold an ext4 a page into them, as Android's APEXes do.
# holes.img has its pages of zeros left out, so the EROFS has holes there whatever mkfs.erofs made
# it; payload.img is the same file with them written. mkfs.erofs leaves those out as well from
# version 1.8 on, which Android 16 and 17 have (1.8.3), and keeps them before. The ext4 has a file
# whose second page is zeros in a block of its own. It needs mkfs.erofs (erofs-utils), mkfs.ext4
# and debugfs (e2fsprogs), and cpio.
#
# The data's disk is an empty ext4 with what Android's /data has: encryption, fs-verity, names
# without large and small letters told apart, and quotas of owners and projects. Its file takes
# room only for what ext4 writes. It is encrypted with the key (32 bytes) as the kernel encrypts
# its writable disk "data" when the host gives that key, which needs uv.
set -euo pipefail

files="$(mktemp -d)"
trap 'rm -rf "$files"' EXIT
cp "$1" "$files/init"
# The program that times the kernel's answers, which build.sh puts beside the test program.
cp "$(dirname "$1")/cost" "$files/cost"
# Lines of eight bytes, each its own number: 80 pages of them.
seq -f '%07g' 0 40959 > "$files/numbers.txt"
mkdir "$files/inner"
cp "$files/numbers.txt" "$files/inner/numbers.txt"
cp "$files/numbers.txt" "$files/inner/again.txt"
head -c 12288 "$files/numbers.txt" > "$files/inner/gap.txt"
truncate -s 4M "$files/ext4.img"
mkfs.ext4 -q -F -b 4096 -m 0 -O ^has_journal,^orphan_file -d "$files/inner" "$files/ext4.img"
# mkfs.ext4 would leave out a page of zeros itself, and the file would have no block there.
block="$(debugfs -R 'bmap /gap.txt 1' "$files/ext4.img" 2>/dev/null)"
[ "$block" -gt 0 ]
dd if=/dev/zero of="$files/ext4.img" bs=4096 seek="$block" count=1 conv=notrunc status=none
{ head -c 4096 /dev/zero; cat "$files/ext4.img"; } > "$files/payload.img"
cp --sparse=always "$files/payload.img" "$files/holes.img"
rm -r "$files/inner" "$files/ext4.img"
rm -f "$2"
echo "the disk is made by: $(mkfs.erofs -V 2>&1 | head -1)"
mkfs.erofs -b4096 -Enoinline_data --chunksize=4096 -T0 --all-root "$2" "$files"

rm "$files"/*
printf 'from the host\n' > "$files/first.txt"
(cd "$files" && printf 'first.txt\n' | cpio --quiet -o -H newc -R 0:0) > "$3"

if [ $# -ge 4 ]; then
  rm -f "$4"
  truncate -s 128M "$4"
  mkfs.ext4 -q -F -b 4096 -O encrypt,verity,casefold,project,quota -E encoding=utf8 "$4"
  uv run "$(dirname "$0")/encrypt-disk.py" "$4" data "$5"
fi
