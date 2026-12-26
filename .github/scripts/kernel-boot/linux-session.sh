#!/usr/bin/env bash
# DSA on an Ubuntu runner as its package installs it, in a user's session with a headless desktop.
# boot-android.sh and check-android.sh source this; it does nothing by itself.
#
# The programs, the unit and the AppArmor profile go where the package puts them, and the service is
# the system's: root with the capabilities of its unit and no others. The kernel runs as this
# user, in this user's session, with the window manager and the device lender, on a headless
# Wayland compositor.

kernel_boot="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
packaging="$kernel_boot/../../../subsystems/dsa/host/platform/linux/packaging"
# What was started here, for the end to stop.
started=()

dsa() { /usr/lib/dsa/bin/dsa "$@"; }

# The service's and Android's programs that a folder has to hold.
dsa_programs=(dsa dsa-linux-hostd dsa-kernel dsa-process dsa-compositor dsa-gfx dsa-devices)

# install_dsa <kernel> <programs> <image> [<more of the service's configuration, in JSON>]
install_dsa() {
    local kernel="$1" programs="$2" image="$3" more="${4:-}" program
    [[ -n "$more" ]] || more='{}'
    sudo install -d /usr/lib/dsa/bin /usr/lib/dsa/kernel /etc/dsa
    for program in "${dsa_programs[@]}"; do
        sudo install -m 0755 "$programs/$program" /usr/lib/dsa/bin/
    done
    sudo install -m 0644 "$kernel" /usr/lib/dsa/kernel/vmlinux
    if [[ -d /sys/kernel/security/apparmor ]]; then
        sudo install -m 0644 "$packaging/apparmor/dsa-container" /etc/apparmor.d/dsa-container
        sudo apparmor_parser -r -W /etc/apparmor.d/dsa-container
    fi
    jq -n --arg image "$image" --argjson more "$more" '{
        image_dir: $image,
        socket: "/run/dsa/host.sock",
        data_disk_size_gb: 16,
        kernel_process: { program: "/usr/lib/dsa/bin/dsa-kernel", kernel: "/usr/lib/dsa/kernel/vmlinux" }
    } + $more' | sudo tee /etc/dsa/dsa-hostd.json
    sudo install -m 0644 "$packaging/systemd/dsa-hostd.service" /etc/systemd/system/dsa-hostd.service
    sudo systemctl daemon-reload
}

# The desktop is one color with nothing on it, so whatever else a picture shows is a window.
background=204060

# Whether the session's keyring is open. It asks nobody while there is none: the bus would start a
# locked one for the question, and the one that is opened with the password could not take its place.
has_a_keyring() {
    [[ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets)" == *true* ]] || return 1
    [[ "$(gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
        --method org.freedesktop.Secret.Service.ReadAlias default 2>&1)" == *collection* ]]
}

# open_session <logs>: the user's session: their service manager with its bus and
# /run/user/<uid>, as a sign-in makes them, their keyring, and a compositor.
open_session() {
    local logs="$1"
    sudo loginctl enable-linger "$USER"
    sudo systemctl start "user@$(id -u).service"
    XDG_RUNTIME_DIR="/run/user/$(id -u)"
    export XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
    # DSA keeps the key of the disk Android's data is on in the user's keyring, which a sign-in with a
    # password opens on a desktop. The password is of this session's own, new keyring only. The keyring
    # is still open when a session was opened here before.
    if ! has_a_keyring; then
        printf 'a test keyring\n' | gnome-keyring-daemon --unlock --components=secrets
        gdbus wait --session --timeout 30 org.freedesktop.secrets || true
    fi
    has_a_keyring || { echo "::error::the session has no keyring to keep keys in"; exit 1; }
    # The debug protocol lets pictures of the desktop be taken, and only a renderer that draws has any to
    # give: the headless desktop's own default draws nothing.
    printf '[shell]\nbackground-color=0xff%s\npanel-position=none\nlocking=false\n' "$background" \
        > "$logs/weston.ini"
    weston --config="$logs/weston.ini" --debug --backend=headless --renderer=pixman --socket=wayland-dsa \
        --idle-time=0 --width=1920 --height=1080 > "$logs/weston.log" 2>&1 &
    weston=$!
    timeout 30 bash -c 'until [[ -S "$XDG_RUNTIME_DIR/wayland-dsa" ]]; do sleep 0.2; done'
    export WAYLAND_DISPLAY=wayland-dsa
}

# start_programs <logs>: the window manager and the device lender, whose words go to <logs>.
start_programs() {
    # It writes down what it and the desktop tell each other, such as when a frame was shown.
    WAYLAND_DEBUG=client /usr/lib/dsa/bin/dsa-compositor > "$1/compositor.log" 2>&1 &
    started+=($!)
    /usr/lib/dsa/bin/dsa-devices > "$1/devices.log" 2>&1 &
    started+=($!)
}

# follow_log <file> <errors>: Android's log as it comes, from before a start on, so a start that
# never completes still leaves its crash records.
follow_log() {
    /usr/lib/dsa/bin/dsa logcat -b all > "$1" 2> "$2" &
    started+=($!)
}

# stop_programs: ends what start_programs and follow_log started, and returns once it has ended. One
# window manager runs in a session: the next, started while this one still holds the session's lock,
# would end at once without a word, and Android would have nothing to draw with.
stop_programs() {
    local program
    [[ ${#started[@]} -eq 0 ]] || kill "${started[@]}" 2> /dev/null || true
    for program in "${started[@]}"; do
        timeout 30 tail --pid="$program" -f /dev/null \
            || { echo "::error::a program of the session did not end in 30 s"; kill -KILL "$program" || true; }
        wait "$program" 2> /dev/null || true
    done
    started=()
}

# close_session: the service and the desktop.
close_session() {
    sudo systemctl stop dsa-hostd.service || true
    kill "$weston" 2> /dev/null || true
}
