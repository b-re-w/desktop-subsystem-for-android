#!/usr/bin/env bash
# Starts Android from an image whose system disk comes in pieces, on the kernel process on Linux through
# the service, and opens an app. Nothing of the disk is there before the first start but the index of its
# pieces, and a server on this computer has the rest. The Image test runs it on an Ubuntu runner.
#
#   start-in-pieces.sh --kernel <vmlinux> --programs <folder, as boot-android.sh takes it>
#                      --image <image folder> --bundles <file> --index <file> --logs <folder>
#                      [--again-without-server]
#
# The image folder is taken without its system.vhdx, so nothing else can be started from. With
# --again-without-server Android is started a second time with nobody to ask for a piece: what a start reads
# is all there after the first one.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source "$here/linux-session.sh"
kernel="" programs="" image="" bundles="" index="" logs="" again=false package=com.android.settings
while [[ $# -gt 0 ]]; do
    case "$1" in
        --kernel) kernel="$2" ;;
        --programs) programs="$2" ;;
        --image) image="$(cd "$2" && pwd)" ;;
        --bundles) bundles="$2" ;;
        --index) index="$2" ;;
        --logs) mkdir -p "$2"; logs="$(cd "$2" && pwd)" ;;
        --again-without-server) again=true; shift; continue ;;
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
if [[ "$again" == true ]]; then
    # What another start may need comes while Android runs. The service says when all of it is there: from then on it
    # is to start without a connection, and not before.
    ready="Android starts without a connection"
    grep -Fq -m1 "$ready" < <(timeout 900 sudo journalctl -u dsa-hostd.service -n all -f --no-pager) \
        || { echo "::error::not all that a start may need came"; exit 1; }
    echo "all that a start may need was there $((SECONDS - began)) s after the first start, and the disk takes" \
        "$(($(sudo stat -c %b "$disk") / 2048)) MiB"
    dsa stop --wait
    kill "$server"
    wait "$server" 2> /dev/null || true
    start second
fi
