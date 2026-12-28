#!/usr/bin/env bash
# Finds out which pieces of 64 KiB of the system's disk Android reads as it starts on the kernel process on
# Linux: in a first start with an empty /data, and in a second one, each until Android has given every program
# the news of its start. The Image test runs it on an Ubuntu runner.
#
#   first-pieces.sh --kernel <vmlinux> --programs <folder, as boot-android.sh takes it>
#                   --image <image folder> --logs <folder> --list <file>
#
# dsa-kernel has to be built with dsx-process/says-pieces: it says each piece in its log when it is asked for
# the first time ("piece asked:"). The list has the numbers of the pieces, one a line, in the order they were
# asked for, for dsa-release first-pieces.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source "$here/linux-session.sh"
kernel="" programs="" image="" logs="" list=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --kernel) kernel="$2" ;;
        --programs) programs="$2" ;;
        --image) image="$(cd "$2" && pwd)" ;;
        --logs) mkdir -p "$2"; logs="$(cd "$2" && pwd)" ;;
        --list) list="$2" ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
    shift 2
done
[[ ! -e ~/.local/share/dsa ]] || { echo "::error::there is an Android already, whose /data is not empty"; exit 1; }
adb="${DSA_ADB:-${ANDROID_HOME:-/usr/local/lib/android/sdk}/platform-tools/adb}"
address=127.0.0.1:58526
size="$(jq -re .direct_mapped.system_disk.bytes "$image/image.json")"
console=~/.local/share/dsa/logs/android-console.log
: > "$logs/asked.txt"

# start <first or second>: starts Android, and returns once most of its programs did what they begin with.
start() {
    local from began=$SECONDS active
    from="$(stat -c %s "$console" 2> /dev/null || echo 0)"
    follow_log "$logs/logcat-$1.txt" "$logs/logcat-$1-errors.txt"
    dsa start --wait --timeout 1200
    active=$SECONDS
    timeout 60 "$adb" connect "$address"
    timeout 300 "$adb" -s "$address" wait-for-device
    timeout 300 "$adb" -s "$address" shell am wait-for-broadcast-idle > "$logs/broadcasts-$1.txt" 2>&1
    echo "With all of the disk here Android was Active $((active - began)) s after the $1 start, and had given every" \
        "program the news of it $((SECONDS - active)) s later"
    # A log that grew too large was renamed before the start, and this is a new one.
    [[ "$(stat -c %s "$console")" -ge "$from" ]] || from=0
    tail -c +"$((from + 1))" "$console" \
        | sed -nE "s/.*piece asked: $size ([0-9]+)\$/\1/p" > "$logs/asked-$1.txt"
    [[ -s "$logs/asked-$1.txt" ]] || { echo "::error::the kernel's process said no piece in the $1 start"; exit 1; }
    cat "$logs/asked-$1.txt" >> "$logs/asked.txt"
}

# Also when a start failed: what is known of it is in the logs.
end() {
    dsa stop --wait || true
    "$adb" kill-server || true
    stop_programs
    close_session
    cp ~/.local/share/dsa/logs/*.log* "$logs/" 2> /dev/null || true
}

install_dsa "$kernel" "$programs" "$image"
open_session "$logs"
trap end EXIT
sudo systemctl start dsa-hostd.service
start_programs "$logs"
dsa settings set developer-mode on
start first
dsa stop --wait
start second
awk '!seen[$0]++' "$logs/asked.txt" > "$list"
echo "Android reads $(sort -u "$logs/asked-first.txt" | wc -l) pieces in its first start and" \
    "$(sort -u "$logs/asked-second.txt" | wc -l) in its second, $(wc -l < "$list") in both together."
