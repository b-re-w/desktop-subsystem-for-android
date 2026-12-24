#!/usr/bin/env bash
# Runs the kernel's first program (dsx/kernel/linux/tests/init.S, or init_arm64.S) with its guest
# processes on a Linux host, as the jobs of the Windows hosts run it, and asks for the same lines
# (first-program.sh).
#
#   linux-guest.sh off <kernel out>: the kernel powers off when it is asked to
#   linux-guest.sh first <kernel out>: a whole run
#   linux-guest.sh ended <kernel out>: the host ends the kernel at once after a sync, and starts it
#     again
#   linux-guest.sh inside <kernel out>: a run in the host's container, after `first`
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
    --link "echo=$link/echo" --folder "shared=$1" --memory 96 --first-files "$out/first.cpio" \
    "$out/vmlinux" "$disks"
}

case $run in
off)
  said=$RUNNER_TEMP/off.txt
  status=0
  timed "$kernel" --power-button "$out/vmlinux" "rdinit=/none rootwait root=/dev/none" < /dev/null > "$said" 2>&1 || status=$?
  tail -n 12 "$said"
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
  synced="init: a file of /data was written and synced"
  folder "$shared"
  bash "$here/first-program.sh" torn "$out" "$shared"
  # What the kernel prints is read as it comes. At the line, its process is killed: nothing of it
  # runs after.
  plain=$disks
  disks="$disks left"
  with_programs "$shared" 2>&1 | tee "$said" | {
    grep -q -m 1 -F "$synced" && pkill -KILL -x "$(basename "$kernel" | cut -c1-15)"
    cat > /dev/null
  } || true
  cat "$said"
  if ! grep -q -F "$synced" "$said"; then
    echo "the guest did not get to syncing its file before it was ended" >&2
    exit 1
  fi
  if grep -q "Attempted to kill init" "$said"; then
    echo "the kernel ended by itself before the host ended it" >&2
    exit 1
  fi
  bash "$here/first-program.sh" left "$said" "$shared"
  said=$RUNNER_TEMP/again.txt status=0
  # This one has the data's disk and its ext4 grow to the host's disk as they are used.
  disks="$plain hosted_disk_grows=data"
  with_programs "$shared" > "$said" 2>&1 || status=$?
  shown "$said" "$status"
  bash "$here/first-program.sh" again "$said" "$shared"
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
*)
  echo "usage: linux-guest.sh off|first|ended|inside <kernel out>" >&2
  exit 2
  ;;
esac
