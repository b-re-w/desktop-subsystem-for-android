#!/usr/bin/env bash
# Runs the kernel's first program (dsx/kernel/linux/tests/init.S, or init_arm64.S) with its guest
# processes on a Linux host, as the jobs of the Windows hosts run it, and asks for the same lines
# (first-program.sh).
#
#   linux-guest.sh off <kernel out>: the kernel powers off when it is asked to
#   linux-guest.sh first <kernel out>: a whole run
#   linux-guest.sh ended <kernel out>: the host ends the kernel at once after a sync, and starts it
#     again
#   linux-guest.sh end <kernel out>: the host has the kernel write what it holds and end (clean-end.sh)
#   linux-guest.sh mounts <kernel out>: what mounts of an ext4 take (mounts.sh)
#   linux-guest.sh plain <kernel out>: files that are the host's files as they are (plain.sh)
#   linux-guest.sh inside <kernel out>: a run in the host's container, after `first`
#   linux-guest.sh full <kernel out>: the guest's data on a volume of the host that is full
#   linux-guest.sh near <kernel out>: the last of the host's volume is left to the host
#
# Run from dsx/, with the package's programs in target/release: the host process of a guest process
# is static there. DATA_KEY is the key of the data's disk, and RUNNER_TEMP where the runs' folders
# and outputs go.
set -euo pipefail
run=$1
out=$2
here=$(cd "$(dirname "$0")" && pwd)
kernel=target/release/dsx-process-kernel
echo_program=target/debug/examples/echo
disks="hosted_disk=system=shared/disk.erofs hosted_disk_writable=spare=shared/spare.img hosted_disk_writable=data=shared/data.img"
# A folder of its own, so that it is not among what the guest finds in the one it mounts.
link=$RUNNER_TEMP/link
mkdir -p "$link"
# The folders of the host the kernel is given beside the shared one.
beside=()

# `timeout`, but what is still running after two minutes says where its threads are first.
timed() {
  "$@" <&0 &
  local child=$! left=1200
  while kill -0 "$child" 2> /dev/null && [ "$left" -gt 0 ]; do
    sleep 0.1
    left=$((left - 1))
  done
  if [ "$left" -gt 0 ]; then
    wait "$child"
    return
  fi
  echo "still running after two minutes"
  for process in $(pgrep dsx-process || true); do
    echo "== process $process: $(tr '\0' ' ' < "/proc/$process/cmdline")"
    for thread in "/proc/$process/task"/*; do
      echo "$(basename "$thread") $(sudo cat "$thread/comm" "$thread/wchan" "$thread/syscall" 2> /dev/null | tr '\n' ' ')"
    done
  done
  # What they ask each other, and their registers. The rest is told without it.
  # shellcheck disable=SC2046
  sudo timeout 60 python3 -I -u "$here/threads.py" $(pgrep dsx-process) 2>&1 || true
  sudo pkill -KILL -x "$(basename "$kernel" | cut -c1-15)" || true
  kill "$child" 2> /dev/null || true
  wait "$child" 2> /dev/null || true
  return 124
}

# Why the run failed, as the host's own kernel has it: a process that ended by a signal, or a call
# that its filter refused.
say_why() {
  local ended=$?
  [ "$ended" -eq 0 ] || sudo dmesg | tail -n 30 || true
}
trap say_why EXIT

shown() {
  cat "$1"
  echo "the host process ended with $2 (124: it was still running after two minutes)"
  named "$1"
}

# A fault in the kernel is told by where it is in the image, which the image's symbols name. The
# kernel's stacks are 16 KiB and begin at a multiple of that: a stack pointer just below one is that
# of a stack that ran over, mostly of a function that calls itself without an end.
named() {
  local at stack
  at=$(grep -a -o 'image offset 0x[0-9a-f]*' "$1" | head -n 1 | cut -d' ' -f3 || true)
  [ -n "$at" ] || return 0
  echo "the fault is in:"
  llvm-symbolizer --obj="$out/vmlinux" --functions --inlines "$at" || true
  stack=$(grep -a -o 'stack pointer 0x[0-9a-f]*' "$1" | head -n 1 | cut -d' ' -f3 || true)
  if [ -n "$stack" ] && [ $((stack & 0x3fff)) -ge $((0x3e00)) ]; then
    echo "its stack pointer is at the end of a block of 16 KiB: the stack may have run over"
  fi
}

# A folder of the host with a file and a folder, which the program mounts, the disk it mounts,
# which the kernel finds in that folder, one it writes, which is empty, and the ext4 of the guest's
# data, whose files hold their bytes in the folder "contents".
folder() {
  rm -rf "$1"
  mkdir -p "$1/inner" "$1/contents"
  printf 'from the host\n' > "$1/word.txt"
  cp "$out/disk.erofs" "$out/data.img" "$1/"
  head -c 4194304 /dev/zero > "$1/spare.img"
  cp "$out/data.cut" "$out/data.longer" "$out/data.broken" "$1/"
  bash "$here/first-program.sh" cut "$out" "$1"
}

# The program reads a line from its console, after the key of the data's disk.
typed() {
  printf '%sdsx\n' "$DATA_KEY"
}

# with_programs <folder>: the run with the programs of the host it reaches, one that loses a file
# and one that sends back what it is sent, also on the network.
with_programs() {
  # The program pings, and a host lets a program without privileges do that only when its group is
  # in this range, which the runner leaves empty.
  sudo sysctl -q -w net.ipv4.ping_group_range="0 2147483647"
  export PEER_ADDRESS="$1/peer.addr"
  typed | timed "$here/lose.sh" "$1" "$echo_program" "$link/echo" "$kernel" --disk-key data \
    --link "echo=$link/echo" --folder "shared=$1" "${beside[@]}" --memory 96 --first-files "$out/first.cpio" \
    "$out/vmlinux" "$disks"
}

# killed_after_sync <folder> <output>: the run, whose kernel the host ends at once after a sync.
killed_after_sync() {
  killed_at "$1" "$2" "init: a file of /data was written and synced"
}

# killed_at <folder> <output> <line>: the run, whose kernel the host ends as soon as it says the line.
killed_at() {
  # What the kernel prints is read as it comes. At the line, its process is killed: nothing of it
  # runs after.
  with_programs "$1" 2>&1 | tee "$2" | {
    grep -q -m 1 -F "$3" && pkill -KILL -x "$(basename "$kernel" | cut -c1-15)"
    cat > /dev/null
  } || true
  cat "$2"
  if ! grep -q -F "$3" "$2"; then
    echo "the guest did not get to where it was to be ended: $3" >&2
    exit 1
  fi
  if grep -q "Attempted to kill init" "$2"; then
    echo "the kernel ended by itself before the host ended it" >&2
    exit 1
  fi
}

# volume <name> <size>: a volume of the host of that size, in a file, which this user can write.
volume() {
  mkdir "$RUNNER_TEMP/$1"
  truncate -s "$2" "$RUNNER_TEMP/$1.img"
  mkfs.ext4 -q -m 0 "$RUNNER_TEMP/$1.img"
  sudo mount -o loop "$RUNNER_TEMP/$1.img" "$RUNNER_TEMP/$1"
  sudo chown "$(id -u):$(id -g)" "$RUNNER_TEMP/$1"
}

# plain_folder <folder>: what the program needs of the host when nothing was cut before.
plain_folder() {
  mkdir -p "$1/inner" "$1/contents"
  printf 'from the host\n' > "$1/word.txt"
  cp "$out/disk.erofs" "$1/"
  head -c 4194304 /dev/zero > "$1/spare.img"
}

# says <what is wrong without it> <output> <line>...: every line is in the output.
says() {
  local wrong=$1 said=$2 line
  shift 2
  for line in "$@"; do
    if ! grep -q -F "$line" "$said"; then
      echo "$wrong: $line" >&2
      exit 1
    fi
  done
}

# no_errors <output>...: no ext4 of the guest had a write that failed, and no processor stood still.
no_errors() {
  bash "$here/stands-still.sh" "$@"
  if grep -E 'Aborting journal|EXT4-fs error|EXT4-fs warning.*error|JBD2: .*(error|Error)|I/O error|Remounting filesystem read-only' "$@"; then
    echo "an ext4 of the guest had an error" >&2
    exit 1
  fi
}

case $run in
off)
  said=$RUNNER_TEMP/off.txt
  status=0
  timed "$kernel" --power-button "$out/vmlinux" "rdinit=/none rootwait root=/dev/none" < /dev/null > "$said" 2>&1 || status=$?
  tail -n 12 "$said"
  bash "$here/stands-still.sh" "$said"
  if [ "$status" != 0 ] || ! grep -q "reboot: Power down" "$said"; then
    echo "the kernel did not power off when it was asked to (it ended with $status)" >&2
    exit 1
  fi
  ;;
first)
  said=$RUNNER_TEMP/guest.txt shared=$RUNNER_TEMP/shared status=0
  folder "$shared"
  with_programs "$shared" > "$said" 2>&1 || status=$?
  shown "$said" "$status"
  bash "$here/first-program.sh" first "$said" "$shared"
  ;;
ended)
  said=$RUNNER_TEMP/ended.txt shared=$RUNNER_TEMP/ended
  folder "$shared"
  bash "$here/first-program.sh" torn "$out" "$shared"
  plain=$disks
  disks="$disks left"
  killed_after_sync "$shared" "$said"
  bash "$here/first-program.sh" left "$said" "$shared"
  said=$RUNNER_TEMP/again.txt status=0
  # This one has the data's disk and its ext4 grow to the host's disk as they are used.
  disks="$plain hosted_disk_grows=data"
  with_programs "$shared" > "$said" 2>&1 || status=$?
  shown "$said" "$status"
  bash "$here/first-program.sh" again "$said" "$shared"
  ;;
end)
  bash "$here/clean-end.sh" "$out" "$RUNNER_TEMP/end" timeout 120 "$kernel"
  ;;
mounts)
  bash "$here/mounts.sh" "$out" "$RUNNER_TEMP/mounts" timeout 120 "$kernel"
  ;;
plain)
  bash "$here/plain.sh" "$out" "$RUNNER_TEMP/plain" timeout 120 "$kernel"
  ;;
inside)
  said=$RUNNER_TEMP/inside.txt shared=$RUNNER_TEMP/shared status=0
  # The container keeps its programs from the host's own addresses, so the one to reach is
  # elsewhere.
  rm -f "$shared/peer.addr"
  python3 -I -c 'import socket, struct, sys; open(sys.argv[1], "wb").write(struct.pack("<H", 2) + struct.pack(">H", 443) + socket.inet_aton(socket.gethostbyname("github.com")) + bytes(8) + struct.pack("<H", 2) + struct.pack(">H", 123) + socket.inet_aton(socket.gethostbyname("time.cloudflare.com")) + bytes(8))' "$shared/far.addr"
  # Another computer for it to ping: a network of its own, whose addresses are not this host's.
  sudo sysctl -q -w net.ipv4.ping_group_range="0 2147483647"
  sudo ip netns add dsx-echo
  sudo ip link add dsx-echo type veth peer name echo netns dsx-echo
  sudo ip addr add 10.213.0.1/24 dev dsx-echo
  sudo ip addr add fd00:64f3::1/64 dev dsx-echo nodad
  sudo ip link set dsx-echo up
  sudo ip -n dsx-echo addr add 10.213.0.2/24 dev echo
  sudo ip -n dsx-echo addr add fd00:64f3::2/64 dev echo nodad
  sudo ip -n dsx-echo link set echo up
  ping -c 1 -w 10 10.213.0.2
  ping -c 1 -w 10 fd00:64f3::2
  python3 -I "$here/echo-address.py" "$shared/echo.addr" 10.213.0.2 fd00:64f3::2
  # The host's administrator starts it for this user, as the package's service does: only it can
  # attach the guard that keeps the guest from the host's own services, and without the guard the
  # container is not on the host's network, which the program asks for.
  # The memory is as much as a whole system is given, so what grows with it is seen too.
  typed | timed "$echo_program" "$link/echo" sudo "$kernel" --inside dsx.test.kernel --as "$(id -un)" --disk-key data \
    --link "echo=$link/echo" --folder "shared=$shared" --folder "link=$link" --memory 8192 \
    --first-files "$out/first.cpio" "$out/vmlinux" "$disks" > "$said" 2>&1 || status=$?
  sudo ip netns del dsx-echo
  shown "$said" "$status"
  bash "$here/first-program.sh" inside "$said"
  ;;
full)
  # The first kernel is ended with its ext4's journal not written out yet, and then other files take
  # the rest of the volume. The next one finds the journal, is told that there is no room for more,
  # and can take things away, reads what is there and unmounts it all, as a system that powers off
  # does. When there is room again all is as before.
  full=$RUNNER_TEMP/full said=$RUNNER_TEMP/full-
  volume full 600M
  # The other files the program uses are on another volume: it is the ext4's that is full.
  shared=$RUNNER_TEMP/roomy
  plain_folder "$shared"
  mkdir "$full/full"
  # The disk's file has holes where nothing was written, as a user's has.
  cp --sparse=always "$out/data.img" "$full/full/data.img"
  beside=(--folder "full=$full/full")
  plain="hosted_disk=system=shared/disk.erofs hosted_disk_writable=spare=shared/spare.img hosted_disk_writable=data=full/data.img hosted_disk_grows=data"
  disks="$plain ended"
  killed_after_sync "$shared" "${said}1.txt"
  if [ "$(stat -c %s "$full/full/data.img.spare")" -ne 16842752 ]; then
    echo "the kernel set no room aside on the host's volume" >&2
    exit 1
  fi
  sync -f "$full"
  filled=0
  for size in 67108864 4194304 262144 65536 4096; do
    while fallocate -l "$size" "$full/filler-$filled" 2> /dev/null; do
      filled=$((filled + 1))
    done
    rm -f "$full/filler-$filled"
  done
  df -k "$full"
  disks="$plain full"
  status=0
  with_programs "$shared" > "${said}2.txt" 2>&1 || status=$?
  shown "${said}2.txt" "$status"
  says "the guest's data is not as it should be on a full volume" "${said}2.txt" \
    "init: what /data synced was there after the kernel ended" \
    "the host's volume is full: what is under way is kept beside it" \
    "init: folders made on a full volume were removed and written" \
    "init: /data was unmounted on a full volume" \
    "Attempted to kill init! exitcode=0x00000800"
  rm "$full"/filler-*
  sync -f "$full"
  disks=$plain
  status=0
  with_programs "$shared" > "${said}3.txt" 2>&1 || status=$?
  shown "${said}3.txt" "$status"
  says "the guest's data is not whole after its volume was full" "${said}3.txt" \
    "init: what /data synced was there after the kernel ended" \
    "Attempted to kill init! exitcode=0x00000700"
  no_errors "$said"[123].txt
  sudo umount "$full"
  ;;
near)
  # The volume has 32 MiB more than the host's 512 MiB when the second kernel starts: a file of the
  # guest's takes them, and is then told that there is no room. That kernel is ended just after
  # files were given room, which its guest changes until then, and the third one finds it theirs.
  near=$RUNNER_TEMP/near said=$RUNNER_TEMP/near- keeps=$((512 << 20))
  volume near 1400M
  shared=$near/near
  plain_folder "$shared"
  cp --sparse=always "$out/data.img" "$shared/data.img"
  free() {
    sync -f "$near"
    df --output=avail -B1 "$near" | tail -1 | tr -d ' '
  }
  plain="$disks hosted_disk_grows=data"
  disks="$plain ended"
  killed_after_sync "$shared" "${said}1.txt"
  fallocate -l $(($(free) - keeps - (32 << 20))) "$near/filler"
  echo "the volume has $(free) bytes free"
  disks="$plain near"
  killed_at "$shared" "${said}2.txt" \
    "init: files of /data were given room, and the host ends the kernel"
  status=0
  with_programs "$shared" > "${said}3.txt" 2>&1 || status=$?
  shown "${said}3.txt" "$status"
  says "the guest did not stop before the host's part of the volume" "${said}3.txt" \
    "init: what a file on the disk of /data let go of in small parts is the host's again" \
    "init: what a file of /data let go of in small parts is the host's again" \
    "init: what files of /data let go of before and after a cut is the host's again" \
    "init: what files of /data were given was theirs after the host ended the kernel" \
    "init: what a file of /data was cut off before it was synced counts for it no more" \
    "init: what files of /data let go of was written again at once on a full volume" \
    "init: what a file of /data was given room for was its own, and what is kept was the system's" \
    "init: what a file of /data was given was its own after a mount and a checkpoint" \
    "init: what /data was before a checkpoint is there after one on a full volume" \
    "init: a file took what the host's volume had for the guest, and was refused the rest" \
    "Attempted to kill init! exitcode=0x00000900"
  left=$(free)
  echo "the volume has $left bytes free, of which $keeps are the host's"
  # The ext4's own blocks and the host's records of its files are a few MiB either way.
  if [ "$left" -lt $((keeps - (8 << 20))) ] || [ "$left" -gt $((keeps + (8 << 20))) ]; then
    echo "the guest left the host another part of the volume than it says" >&2
    exit 1
  fi
  no_errors "$said"[123].txt
  sudo umount "$near"
  ;;
*)
  echo "usage: linux-guest.sh off|first|ended|end|mounts|plain|inside|full|near <kernel out>" >&2
  exit 2
  ;;
esac
