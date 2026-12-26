#!/usr/bin/env bash
# lose.sh <folder> <command> [argument...]: runs a command that loses a file, as the example `lose`
# does on Windows: its contents go as they do when the disk it is on is pulled out.
#
# While the command runs, <folder>/lost has the file `page.bin`, which is on a disk of its own (a
# file of this computer behind the device mapper) and whole at first. Once a file `lose` is made in
# the folder, the disk fails everything it is asked for, what the host had read ahead of the file is
# dropped, and the file `gone` is made. Ends with the command's status. It needs sudo.
set -euo pipefail
folder=$1/lost
shift
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/lose.XXXXXX")
name=dsx-lost
loop=
watcher=

let_go() {
  set +e
  [ -z "$watcher" ] || kill "$watcher" 2> /dev/null
  sudo umount -l "$folder/page.bin" 2> /dev/null
  sudo umount -l "$work/disk" 2> /dev/null
  sudo dmsetup remove --force --retry "$name" 2> /dev/null
  [ -z "$loop" ] || sudo losetup -d "$loop" 2> /dev/null
  rm -rf "$folder" "$work"
}
trap let_go EXIT

mkdir "$folder" "$work/disk"
truncate -s 16M "$work/image"
loop=$(sudo losetup --show -f "$work/image")
size=$(sudo blockdev --getsz "$loop")
sudo dmsetup create "$name" --table "0 $size linear $loop 0"
sudo mkfs.ext4 -q -O ^has_journal "/dev/mapper/$name"
sudo mount "/dev/mapper/$name" "$work/disk"
head -c $((512 << 10)) /dev/zero | tr '\0' d | sudo tee "$work/disk/page.bin" > /dev/null
sudo chown "$(id -u):$(id -g)" "$work/disk/page.bin"
sync -f "$work/disk/page.bin"
# Only what is not in the host's cache is read from the disk again.
echo 1 | sudo tee /proc/sys/vm/drop_caches > /dev/null
# The folder itself stays on the computer's own disk, where `gone` can still be made.
: > "$folder/page.bin"
sudo mount --bind "$work/disk/page.bin" "$folder/page.bin"

lose_when_asked() {
  while [ ! -e "$folder/lose" ]; do
    sleep 0.05
  done
  sudo dmsetup suspend --noflush --nolockfs "$name"
  sudo dmsetup reload "$name" --table "0 $size error"
  sudo dmsetup resume "$name"
  echo 1 | sudo tee /proc/sys/vm/drop_caches > /dev/null
  : > "$folder/gone"
}
lose_when_asked < /dev/null &
watcher=$!

status=0
"$@" || status=$?
exit "$status"
