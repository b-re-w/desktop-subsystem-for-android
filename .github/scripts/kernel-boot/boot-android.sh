#!/usr/bin/env bash
# Boots an Android image on the kernel process on Linux through the service, as an installed DSA
# does, and checks that the image and the kernel agree. The Image test runs it on an Ubuntu runner
# (boot-android.ps1 is the same for Windows).
#
#   boot-android.sh --kernel <vmlinux> --programs <folder of dsa, dsa-linux-hostd, dsa-kernel,
#                   dsa-process, dsa-compositor, dsa-gfx and dsa-devices> --image <image folder>
#                   --crash-probe <folder of dsa-crash-probe and tombstone.sh>
#                   [--addon <ARM translation package>] --logs <folder> [--package <app>] [--start-timeout <seconds>]
#
# The programs, the unit and the AppArmor profile go where the package puts them, and the service is
# the system's: root with the capabilities of its unit and no others. The kernel runs as this
# user, in this user's session, with the window manager and the device lender, on a headless
# Wayland compositor. The script waits for Android to be Active (boot completed and the agent
# connected), which the CLI hears from the service, and for Android to say it displayed an app's
# window, which it writes in its log once the window has drawn. The timeouts are the only bound. Then
# it reads the kernel's console log and Android's log for what the image needs of the kernel
# (kernel-lines.tsv). Android is then started once more, with the add-on installed where one is
# given (an arm64 Android has none to install), whose disk the kernel has to mount. Each time a picture of the desktop is kept beside the logs, and it has to show
# the app's window with a page in it (window_picture.py).
#
# Developer mode is on, and adb runs for the first time once Android already does: it gets in with the
# key it makes then, which the service gives Android as adb connects. Through it Android trims its file
# systems (`sm fstrim`, what it does by itself once a day), and both ext4s of the user's disk have to
# have been trimmed. A program as large as Android's largest process crashes then, and Android has to
# write its whole tombstone. DSA_ADB names the adb to use; without it, it is the Android SDK's.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
packaging="$here/../../../subsystems/dsa/host/platform/linux/packaging"
kernel="" programs="" image="" crash_probe="" addon="" logs="" package=com.android.settings start_timeout=1200
while [[ $# -gt 0 ]]; do
    case "$1" in
        --kernel) kernel="$2" ;;
        --programs) programs="$2" ;;
        --image) image="$(cd "$2" && pwd)" ;;
        --crash-probe) crash_probe="$(cd "$2" && pwd)" ;;
        --addon) addon="$(cd "$2" && pwd)" ;;
        --logs) mkdir -p "$2"; logs="$(cd "$2" && pwd)" ;;
        --package) package="$2" ;;
        --start-timeout) start_timeout="$2" ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
    shift 2
done
for file in "$kernel" "$image/system.vhdx" "$image/image.json" "$programs/dsa" \
    "$crash_probe/dsa-crash-probe" "$crash_probe/tombstone.sh" \
    "$programs"/dsa-{linux-hostd,kernel,process,compositor,gfx,devices}; do
    [[ -f "$file" ]] || { echo "::error::$file is missing"; exit 1; }
done

sudo install -d /usr/lib/dsa/bin /usr/lib/dsa/kernel /etc/dsa
sudo install -m 0755 "$programs"/dsa "$programs"/dsa-* /usr/lib/dsa/bin/
sudo install -m 0644 "$kernel" /usr/lib/dsa/kernel/vmlinux
if [[ -d /sys/kernel/security/apparmor ]]; then
    sudo install -m 0644 "$packaging/apparmor/dsa-container" /etc/apparmor.d/dsa-container
    sudo apparmor_parser -r -W /etc/apparmor.d/dsa-container
fi
jq -n --arg image "$image" '{
    image_dir: $image,
    socket: "/run/dsa/host.sock",
    data_disk_size_gb: 16,
    kernel_process: { program: "/usr/lib/dsa/bin/dsa-kernel", kernel: "/usr/lib/dsa/kernel/vmlinux" }
}' | sudo tee /etc/dsa/dsa-hostd.json
sudo install -m 0644 "$packaging/systemd/dsa-hostd.service" /etc/systemd/system/dsa-hostd.service
sudo systemctl daemon-reload

# The user's session: their service manager with its bus and /run/user/<uid>, as a sign-in makes
# them, their keyring, and a compositor.
sudo loginctl enable-linger "$USER"
sudo systemctl start "user@$(id -u).service"
XDG_RUNTIME_DIR="/run/user/$(id -u)"
export XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
# DSA keeps the key of the disk Android's data is on in the user's keyring, which a sign-in with a
# password opens on a desktop. The password is of this session's own, new keyring only.
printf 'a test keyring\n' | gnome-keyring-daemon --unlock --components=secrets
[[ "$(gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
    --method org.freedesktop.Secret.Service.ReadAlias default)" == *collection* ]] \
    || { echo "::error::the session has no keyring to keep keys in"; exit 1; }
# The debug protocol lets the pictures below be taken, and only a renderer that draws has any to
# give: the headless desktop's own default draws nothing. The desktop is one color with nothing on
# it, so whatever else a picture shows is a window.
background=204060
printf '[shell]\nbackground-color=0xff%s\npanel-position=none\nlocking=false\n' "$background" \
    > "$logs/weston.ini"
weston --config="$logs/weston.ini" --debug --backend=headless --renderer=pixman --socket=wayland-dsa \
    --idle-time=0 --width=1920 --height=1080 > "$logs/weston.log" 2>&1 &
started=($!)
timeout 30 bash -c 'until [[ -S "$XDG_RUNTIME_DIR/wayland-dsa" ]]; do sleep 0.2; done'
export WAYLAND_DISPLAY=wayland-dsa

dsa() { /usr/lib/dsa/bin/dsa "$@"; }
adb="${DSA_ADB:-${ANDROID_HOME:-/usr/local/lib/android/sdk}/platform-tools/adb}"
[[ -x "$adb" ]] || { echo "::error::$adb is missing"; exit 1; }
# This user has no key of adb's until adb runs below. One that is there is theirs to remove.
[[ ! -e ~/.android/adbkey ]] || { echo "::error::adb has run already: there is a ~/.android/adbkey"; exit 1; }
problems=()
# Where Android's adbd is reached.
address=127.0.0.1:58526
with_addon=0
# Whether the Android that was started last got to running. When it did not, that is the one error:
# what the checks below miss then only follows from it.
android_runs=0
sudo systemctl start dsa-hostd.service || problems+=("the service did not start")
# It writes down what it and the desktop tell each other, for picture_of_the_window.
WAYLAND_DEBUG=client /usr/lib/dsa/bin/dsa-compositor > "$logs/compositor.log" 2>&1 &
started+=($!)
/usr/lib/dsa/bin/dsa-devices > "$logs/devices.log" 2>&1 &
started+=($!)
# Android's log as it comes, from before each boot, so a boot that never completes still leaves its
# crash records here.
follow_log() {
    stream="$logs/$1.txt"
    /usr/lib/dsa/bin/dsa logcat -b all > "$stream" 2> "$logs/$1-errors.txt" &
    started+=($!)
}

# Read as it is written: it ends at the line, or at the time given.
drew_a_window() {
    grep -Fq -m1 "Displayed $package/" < <(timeout 180 tail -n +1 -f "$stream") \
        || problems+=("$package drew no window")
}

# Follows what the desktop tells the window manager of its frames from here on: it says of each frame
# of a window when that reached the screen (wp_presentation_feedback.presented).
follow_shown_frames() {
    # Counted before the reader starts, which may be after the first frame.
    local said_before
    said_before="$(wc -l < "$logs/compositor.log")"
    exec {shown}< <(tail --pid=$$ -n +"$((said_before + 1))" -f "$logs/compositor.log" \
        | grep --line-buffered -E 'wp_presentation_feedback@[0-9]+\.presented')
}

# Waits until a frame of the window reached the screen and takes a picture then, and again only when
# the desktop says it showed another: the first ones can be of the app's starting picture, which
# goes when its page comes, and that page's frame is told as well. A window that shows nothing new
# for a minute without a page in it has none.
picture_of_the_window() {
    local said="no frame of the window reached the screen"
    while read -r -t 60 -u "$shown"; do
        # Frames that were shown meanwhile are in the same picture.
        while read -r -t 0 -u "$shown"; do read -r -u "$shown"; done
        rm -f "$logs"/wayland-screenshot-*.png
        XDG_PICTURES_DIR="$logs" timeout 30 weston-screenshooter 2>> "$logs/weston-screenshooter.log" \
            && mv "$logs"/wayland-screenshot-*.png "$logs/$1.png" \
            || { problems+=("no picture of the desktop was taken"); return; }
        if said="$(uv run "$here/window_picture.py" "$logs/$1.png" "$background")"; then
            echo "$1.png shows $said"
            return
        fi
    done
    problems+=("$1.png: $said")
}

# nfr9_androids_own_trim_reaches_both_disks, and
# fr36_a_key_adb_made_after_androids_start_is_in_place_before_adb_reaches_adbd on this host.
trim_through_adb() {
    "$adb" start-server && "$adb" connect "$address" || { problems+=("adb did not connect"); return; }
    timeout 60 "$adb" -s "$address" wait-for-device \
        || { problems+=("adb did not get in with the key it made after Android's start"); return; }
    # It ends once vold has trimmed them all.
    timeout 120 "$adb" -s "$address" shell sm fstrim \
        || problems+=("Android did not end the trim it was asked for within two minutes")
}

# Writes down where the time went until now, to be compared from one call to the next (`$1` says when):
# in host-times.txt what this computer's kernel counted for Android's processes and for each thread of
# Android's kernel, how long it ran and how long it was ready and had no processor, and, given a second
# argument, what Android counts at the same moment. In the console log Android's kernel itself says what
# each thread of Android did since it was asked before (the lines "spent:").
say_times() {
    local pid
    {
        echo "== $1"
        for pid in $(pgrep -x dsa-kernel); do
            sudo sh -c 'cd "/proc/$1/task" && for one in *; do
                echo "kernel thread $(cat "$one/comm"): $(cat "$one/schedstat") (ns it ran, ns it waited, turns)"
            done' sh "$pid" || true
        done
        # Fields 14 and 15 of stat, counted after the name, which may have spaces.
        for pid in $(pgrep -x dsa-kernel) $(pgrep -x dsa-process); do
            echo "$(cat "/proc/$pid/comm") $(sed 's/.*) //' "/proc/$pid/stat")"
        done | awk '{ user[$1] += $13; kernel[$1] += $14; count[$1]++ }
            END { for (name in count)
                print count[name], name, "used", user[name], "ticks of user time and", kernel[name], "of kernel time" }'
        head -1 /proc/stat
        if [[ -n "${2-}" ]]; then
            echo "Android's own count, in its /proc/stat and /proc/pressure/cpu:"
            timeout 60 "$adb" -s "$address" shell 'head -1 /proc/stat; cat /proc/pressure/cpu'
        fi
    } >> "$logs/host-times.txt" 2>&1 || true
    # Only the process that hears the signal is sent it: any other of the name would end of it.
    for pid in $(pgrep -x dsa-kernel); do
        if (( 0x$(sed -n 's/^SigBlk:[[:space:]]*//p' "/proc/$pid/status") & 0x200 )); then
            sudo kill -USR1 "$pid" || true
        fi
    done
}

# nfr5_the_crash_of_a_process_with_many_threads_leaves_a_whole_tombstone: tombstoned waits 10
# seconds for a tombstone, so a slower crash_dump loses the crash report of system_server. The shell user may
# not make system_server crash, so a program as large does it by itself (dsa-crash-probe). What
# crash_dump did meanwhile is in crash-dump.txt.
crash_with_many_threads() {
    timeout 60 "$adb" -s "$address" push "$crash_probe/dsa-crash-probe" "$crash_probe/tombstone.sh" \
        /data/local/tmp/ || { problems+=("the program that crashes was not copied to Android"); return; }
    timeout 180 "$adb" -s "$address" shell sh /data/local/tmp/tombstone.sh 2>&1 | tee "$logs/crash-dump.txt" \
        || problems+=("Android wrote no whole tombstone of a process with 161 threads in tombstoned's 10 seconds, or the look at it broke off (adb shell ended with ${PIPESTATUS[0]})")
}

boot() {
    local from=$SECONDS
    dsa settings set developer-mode on || { problems+=("developer mode was not turned on"); return; }
    follow_log logcat-stream
    dsa start --wait --timeout "$start_timeout" || { problems+=("Android did not start"); return; }
    android_runs=1
    echo "Android was Active $((SECONDS - from)) s after the start"
    say_times "Android is Active"
    dsa status || problems+=("dsa status failed")
    follow_shown_frames
    dsa launch "$package" || problems+=("$package did not open")
    drew_a_window
    picture_of_the_window window
    trim_through_adb
    say_times "before the crash" too
    crash_with_many_threads
    say_times "after the crash" too
    dsa logcat -d -b all > "$logs/logcat.txt" || problems+=("dsa logcat failed")
}

boot_again() {
    if [[ -n "$addon" ]]; then
        # The add-on goes on the user's add-on disk, which the next start attaches.
        dsa arm-translation install "$addon" || { problems+=("the add-on was not installed"); return; }
        with_addon=1
    fi
    dsa stop --wait || { problems+=("Android did not stop"); return; }
    follow_log logcat-stream-again
    android_runs=0
    dsa start --wait --timeout "$start_timeout" \
        || { problems+=("Android did not start a second time"); return; }
    android_runs=1
    dsa arm-translation status || problems+=("dsa arm-translation status failed")
    follow_shown_frames
    dsa launch "$package" || problems+=("$package did not open the second time")
    drew_a_window
    picture_of_the_window window-again
}
if [[ ${#problems[@]} -eq 0 ]]; then boot; fi
# Whatever the first start lacked, the second is told about as well.
if [[ $android_runs -eq 1 ]]; then boot_again; fi

dsa stop --wait || [[ $android_runs -eq 0 ]] || problems+=("Android did not stop")
"$adb" kill-server || true
kill "${started[@]:1}" 2> /dev/null || true
sudo systemctl stop dsa-hostd.service || true
kill "${started[0]}" 2> /dev/null || true
sudo journalctl -u dsa-hostd.service --no-pager > "$logs/dsa-hostd.log" || true
sudo dmesg > "$logs/dmesg.txt" || true
cp ~/.local/share/dsa/logs/*.log* "$logs/" 2> /dev/null || true

console="$logs/android-console.log"
if [[ $android_runs -eq 0 ]]; then
    echo "Android did not get to running, so nothing it said is checked"
elif [[ ! -s "$console" ]]; then
    problems+=("the kernel wrote no console log")
else
    while IFS=$'\t' read -r kind line meaning; do
        if [[ "$kind" == required ]]; then
            grep -Fq -- "$line" "$console" || problems+=("$meaning")
        else
            for file in "$console" "$logs"/logcat{,-stream,-stream-again}.txt; do
                if [[ -f "$file" ]] && grep -Fq -- "$line" "$file"; then
                    problems+=("$meaning: $(basename "$file") says '$line'")
                fi
            done
        fi
    done < "$here/kernel-lines.tsv"
    for disk in /metadata /mnt/vendor/dsa-data; do
        grep -aEqs "Trimmed [1-9][0-9]* bytes on $disk " "$logs"/logcat{,-stream}.txt \
            || problems+=("Android's trim gave back nothing of $disk, so what is free there keeps its room on the host's disk")
    done
    # Android's APEXes are file systems in files of the image, whose pages are the host's already.
    # The kernel says which one it keeps a second copy of all the same, and why, and the same of the
    # files in an APEX that are compressed, or that no host's pages are used for.
    while IFS= read -r line; do
        problems+=("what is read of an APEX is in memory twice: $line")
    done < <(grep -aE -e ', on erofs, is in memory twice' \
        -e 'the kernel keeps a copy of what is read of .* of /[^ ]+/apex/[^ ]+:' "$console" | head -5)
    if [[ $with_addon -eq 1 ]]; then
        # The add-on disk's own partition and the one over the add-on's image are each a mount.
        mounted="$(cat "$logs"/android-console*.log* \
            | sed -nE 's/.*erofs:? \(device (addons[0-9]+)\): mounted.*/\1/p' | sort -u)"
        echo "mounted from the add-on disk: "$mounted
        [[ "$(grep -c . <<< "$mounted")" -eq 2 ]] \
            || problems+=("the kernel did not mount the add-on disk's own partition and the add-on's image")
    fi
    grep -F -e avb -e verity -e cpuset -e bow -e /data "$console" | head -80 || true
fi

if [[ ${#problems[@]} -gt 0 ]]; then
    for problem in "${problems[@]}"; do echo "::error::$problem"; done
    tail -n 60 "$logs/dsa-hostd.log" || true
    if [[ -s "$console" ]]; then tail -n 60 "$console"; fi
    exit 1
fi
echo "Android booted on the kernel process with its own mount table, verified, and opened a window"
