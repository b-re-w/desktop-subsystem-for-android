#!/usr/bin/env bash
# Starts Android from an image whose system disk comes in pieces, on the kernel process on Linux through
# the service, and opens an app. Nothing of the disk is there before the first start but the index of its
# pieces, and a server on this computer has the rest. The Image test runs it on an Ubuntu runner.
#
#   start-in-pieces.sh --kernel <vmlinux> --programs <folder, as boot-android.sh takes it>
#                      --image <image folder> --bundles <file> --index <file> --logs <folder>
#                      [--starts-without-server]
#
# dsa-kernel has to be built with dsx-process/says-pieces for the last: it says each piece in its log when it is
# asked for the first time.
#
# The image folder is taken without its system.vhdx, so nothing else can be started from. With
# --starts-without-server Android is started five times more with nobody to ask for a piece, each time in another
# way, since no two starts read the same: as the first, with one processor, with two and an app that is opened,
# after that app was open, and with two days that pass while it runs. One that stands still is stopped, and the
# next one begins. starts-without-server.py says how they went, by what is in the logs.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source "$here/linux-session.sh"
kernel="" programs="" image="" bundles="" index="" logs="" offline=false package=com.android.settings
while [[ $# -gt 0 ]]; do
    case "$1" in
        --kernel) kernel="$2" ;;
        --programs) programs="$2" ;;
        --image) image="$(cd "$2" && pwd)" ;;
        --bundles) bundles="$2" ;;
        --index) index="$2" ;;
        --logs) mkdir -p "$2"; logs="$(cd "$2" && pwd)" ;;
        --starts-without-server) offline=true; shift; continue ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
    shift 2
done
[[ ! -e ~/.local/share/dsa ]] || { echo "::error::there is an Android already, whose /data is not empty"; exit 1; }
[[ ! -e /var/lib/dsa/direct-mapped ]] || { echo "::error::there is a system disk already"; exit 1; }
port=8765

taken="$logs/image"
mkdir "$taken"
for file in "$image"/*; do
    case "${file##*/}" in
        system.vhdx | signed-target_files.zip) ;;
        *) ln "$file" "$taken/" 2> /dev/null || cp "$file" "$taken/" ;;
    esac
done
cp "$index" "$taken/system.pieces.index"
jq -n --arg url "http://127.0.0.1:$port/system.pieces" --argjson size "$(stat -c %s "$bundles")" \
    '{ url: $url, size: $size }' > "$taken/system.pieces.json"

uv run "$here/pieces-server.py" "$bundles" "$port" "$logs/asked-of-server.txt" > "$logs/server.txt" 2>&1 &
server=$!
timeout 60 grep -Fq -m1 ready < <(tail --pid="$server" -n +1 -F "$logs/server.txt" 2> /dev/null)

end() {
    dsa stop --wait || true
    stop_programs
    close_session
    kill "$server" 2> /dev/null || true
    sudo journalctl -u dsa-hostd.service --no-pager > "$logs/dsa-hostd.log" || true
    cp ~/.local/share/dsa/logs/*.log* "$logs/" 2> /dev/null || true
    # What was waited for and did not come, for whoever wants to know which files those are.
    sed -n 's/.*pieces of the system disk came; .* the first of them piece \([0-9][0-9]*\).*/\1/p' "$logs/dsa-hostd.log" \
        | sort -nu > "$logs/did-not-come.txt" || true
    grep -F "waits for a part of the system disk" "$logs/dsa-hostd.log" || true
    # The image's files are the image job's artifact already.
    rm -r "$taken"
}

install_dsa "$kernel" "$programs" "$taken"
# No release takes such an image yet.
sudo install -d /etc/systemd/system/dsa-hostd.service.d
printf '[Service]\nEnvironment=DSA_SYSTEM_IN_PIECES=1\n' \
    | sudo tee /etc/systemd/system/dsa-hostd.service.d/pieces.conf
sudo systemctl daemon-reload
open_session "$logs"
trap end EXIT
sudo systemctl start dsa-hostd.service
start_programs "$logs"
adb="${DSA_ADB:-${ANDROID_HOME:-/usr/local/lib/android/sdk}/platform-tools/adb}"
address=127.0.0.1:58526
[[ "$offline" == false ]] || dsa settings set developer-mode on

# start <name>: until Android is Active and an app's window has drawn.
start() {
    local stream="$logs/logcat-$1.txt" from=$SECONDS
    follow_log "$stream" "$logs/logcat-$1-errors.txt"
    dsa start --wait --timeout 1200 || { echo "::error::Android did not start from pieces ($1)"; exit 1; }
    echo "Android was Active $((SECONDS - from)) s after the $1 start"
    dsa launch "$package"
    grep -Fq -m1 "Displayed $package/" < <(timeout 180 tail -n +1 -f "$stream") \
        || { echo "::error::$package drew no window ($1)"; exit 1; }
    echo "$package drew its window $((SECONDS - from)) s after the $1 start"
}

began=$SECONDS
start first
disk="$(ls -d /var/lib/dsa/direct-mapped/pieces/*/system.img)"
echo "$(awk '{ all += $2 } END { printf "%.0f MiB in %d questions", all / 1048576, NR }' "$logs/asked-of-server.txt")" \
    "came, and the disk takes $(($(sudo stat -c %b "$disk") / 2048)) of its $(($(sudo stat -c %s "$disk") / 1048576)) MiB"
[[ "$offline" == true ]] || exit 0

# A start is over once all is there that another one may need. So the next one has nobody to ask.
echo "all that a start may need was there $((SECONDS - began)) s after the first start began"
dsa stop --wait
kill "$server"
wait "$server" 2> /dev/null || true
console=~/.local/share/dsa/logs/android-console.log
size="$(sudo stat -c %s "$disk")"

android() { timeout 60 "$adb" -s "$address" shell "$@"; }

# settled: until Android has given every program the news of its start, or of the time. Says how long that took.
settled() {
    local from=$SECONDS
    if timeout 180 "$adb" -s "$address" shell am wait-for-broadcast-idle > /dev/null 2>&1; then
        echo "$((SECONDS - from)) s"
    else
        echo "not in 180 s"
    fi
}

# without <name> <what it is, in words> [<app to open>] [<days that pass>]
without() {
    local name="$1" what="$2" app="${3:-}" days="${4:-0}" from active=no idle=- drew=- since at stream="$logs/logcat-$1.txt"
    sudo cat "$disk.here" > "$logs/here-$name"
    at="$(stat -c %s "$console" 2> /dev/null || echo 0)"
    since="$(date +%s)"
    from=$SECONDS
    follow_log "$stream" "$logs/logcat-$name-errors.txt"
    if dsa start --wait --timeout 240; then
        active="$((SECONDS - from)) s"
        timeout 60 "$adb" connect "$address" > /dev/null || true
        timeout 60 "$adb" -s "$address" wait-for-device || true
        idle="$(settled)"
        from=$SECONDS
        dsa launch "$package" || true
        if grep -Fq -m1 "Displayed $package/" < <(timeout 60 tail -n +1 -f "$stream"); then
            drew="$((SECONDS - from)) s"
        else
            drew=no
        fi
        [[ -z "$app" ]] || { dsa launch "$app" && android am wait-for-broadcast-idle > /dev/null; } || true
        if [[ "$days" != 0 ]]; then
            android cmd alarm set-time "$((($(date +%s) + days * 86400) * 1000))" || true
            echo "the time in Android is $(android date || true)"
            idle="$idle, then $(settled)"
        fi
    else
        echo "::warning::Android stood still in a start without a server ($what)"
    fi
    sudo journalctl -u dsa-hostd.service --since "@$since" --no-pager > "$logs/service-$name.txt" || true
    dsa stop --wait || true
    # A log that grew too large was renamed before the start, and this is a new one.
    [[ "$(stat -c %s "$console")" -ge "$at" ]] || at=0
    tail -c +"$((at + 1))" "$console" | sed -nE "s/.*piece asked: $size ([0-9]+)\$/\1/p" > "$logs/asked-$name.txt"
    printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$what" "$active" "$idle" "$drew" | tee -a "$logs/starts.tsv"
}

processors() {
    sudo systemctl set-property --runtime dsa-hostd.service "AllowedCPUs=$1" \
        || echo "::warning::Android keeps the processors it had"
}

without second "as the first"
processors 0
without third "with one processor"
processors 0-1
without fourth "with two processors, and an app is opened" com.android.deskclock
processors "0-$(($(nproc --all) - 1))"
without fifth "after that app was open"
without sixth "two days pass" "" 2
"$adb" kill-server || true
