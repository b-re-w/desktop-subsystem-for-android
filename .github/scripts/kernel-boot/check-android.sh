#!/usr/bin/env bash
# Checks what an app and a user see of Android on the kernel process on Linux: the checks of
# subsystems/dsa/host/platform/linux/tests, run one after another against as few starts of Android
# as they allow, since a start takes longer than most of them. The Image test runs it on an Ubuntu
# runner, after boot-android.sh.
#
#   check-android.sh --kernel <vmlinux> --programs <folder, as boot-android.sh takes it>
#                    --image <image folder> --tests <folder of the checks' programs>
#                    --work <folder for the user's volume and the mirror> --logs <folder>
#                    [--start-timeout <seconds>] [--against <folder with another dsa-kernel and dsa-process>]
#
# DSA_ADB, DSA_MEDIA_PROBE, DSA_WIDGET_PROBE, DSA_ARM_PROBE, DSA_GMS_PROBE and DSA_GRAPHICS_TEST_APPS
# name the adb and the apps the checks take.
#
# Three starts, each of which has what the one before it left for it:
#   1. a new Android, whose user never turned developer mode on: the system as it is shipped, the
#      windows, the media, the names and the graphics. At its end a small Google apps build and
#      Widevine are installed, and root elevation is turned on.
#   2. with those: what they lay over the system, root for an app, and /data in the host's room,
#      which root helps to fill. At its end Widevine is removed, and LiteGapps' own build installed.
#   3. with that build, as a user has it: the measurements of the idle time and of the memory.
#
# What the checks are for, and what one cannot look at on a release of Android, is in user-checks.tsv: the
# same checks run on every release DSA supports, and leaving one out takes a reason there.
#
# Every check runs even when another failed, so that one failure does not hide the others, and the
# script fails at the end with all of them. Each check bounds itself, and what a start left
# to look at (hostd.log, compositor.log, devices.log, guest.log, android-console.log, and a folder
# and the words of each check) is in a folder of its own under the logs.
#
# With --against nothing of that runs. The kernel's program and that of the guest's processes are changed for
# another commit's and back, with one image and one kernel, and Android starts by turns with each: two runners
# differ by more than two commits do. Each start resizes an app some times, and compare-resizes.py says what
# came of it. A resize over its limit is no failure there, since both commits are only measured.
#
# The user's volume is an ext4 of this script's own, so /data can be filled without the computer's
# disk being. For that and for a new Android, what DSA has of this user is removed first,
# so it runs on GitHub's runners only.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source "$here/linux-session.sh"
host="$(cd "$packaging/.." && pwd)"
kernel="" programs="" image="" tests="" work="" logs="" start_timeout=1200 against=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --kernel) kernel="$2" ;;
        --programs) programs="$2" ;;
        --image) image="$(cd "$2" && pwd)" ;;
        --tests) tests="$(cd "$2" && pwd)" ;;
        --work) mkdir -p "$2"; work="$(cd "$2" && pwd)" ;;
        --logs) mkdir -p "$2"; logs="$(cd "$2" && pwd)" ;;
        --start-timeout) start_timeout="$2" ;;
        --against) against="$(cd "$2" && pwd)" ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
    shift 2
done
[[ "${GITHUB_ACTIONS:-}" == true ]] \
    || { echo "this removes the Android of the user it runs as, so it runs on GitHub's runners only" >&2; exit 2; }
for file in "$kernel" "$image/system.vhdx" "$image/image.json" "${dsa_programs[@]/#/$programs/}" \
    "$tests"/{widgets,system_screens,media,graphics,resize,dns,disk,overlays} "$DSA_ADB" \
    "$DSA_MEDIA_PROBE" "$DSA_WIDGET_PROBE" "$DSA_ARM_PROBE" "$DSA_GMS_PROBE" \
    "$DSA_GRAPHICS_TEST_APPS"/hello-{gl2,vulkan}.apk; do
    [[ -f "$file" ]] || { echo "::error::$file is missing"; exit 1; }
done
problems=()

# Nothing of an earlier Android: its disk, its add-ons and the settings, and adb's key, which adb makes
# again once the first Android here runs. The user's keys stay, in the keyring and beside the settings.
sudo systemctl stop dsa-hostd.service 2> /dev/null || true
"$DSA_ADB" kill-server || true
rm -f ~/.android/adbkey ~/.android/adbkey.pub
sudo rm -rf /var/lib/dsa/{settings,addons,gapps} ~/.local/share/dsa
truncate -s 16G "$work/user-volume.img"
mkfs.ext4 -q -m 0 "$work/user-volume.img"
install -d ~/.local/share ~/.local/share/dsa
sudo mount -o loop "$work/user-volume.img" ~/.local/share/dsa
sudo rmdir ~/.local/share/dsa/lost+found
sudo chown "$(id -u):$(id -g)" ~/.local/share/dsa
chmod 0700 ~/.local/share/dsa

# The service takes a root request's answer from this folder in place of the desktop's prompt. Only root
# may write there, since who can answer can have root.
export DSA_ROOT_APPROVER=/var/lib/dsa-check/approver
sudo rm -rf /var/lib/dsa-check
sudo install -d -m 0755 /var/lib/dsa-check "$DSA_ROOT_APPROVER"
# Google Play comes from a mirror of LiteGapps' project, which the checks fill.
export DSA_GAPPS_MIRROR="$work/litegapps"
mkdir -p "$DSA_GAPPS_MIRROR"
install_dsa "$kernel" "$programs" "$image" "$(jq -n --arg approver "$DSA_ROOT_APPROVER" \
    --arg mirror "file://$DSA_GAPPS_MIRROR" '{ test_root_approver: $approver, gapps_project: $mirror }')"
open_session "$logs"

# The release this image is of.
android="$(jq -er .android_major "$image/image.json")"

# left_out <check>: why this release has none of it, from user-checks.tsv; fails when it has.
left_out() {
    awk -F'\t' -v check="$1" -v release="$android:" '$3 == check && index($4, release) == 1 { print $4; found = 1 }
        END { exit !found }' "$here/user-checks.tsv"
}

# check <program> <test>: runs one, whose words go to a file of the start's. One that did not look at
# anything is a failure too: a name no test has, or a check that found no Android.
check() {
    local said="$start_logs/$2.txt" why
    if why="$(left_out "$2")"; then
        echo "::notice::$2 is left out on Android $why"
        return
    fi
    echo "::group::$2"
    if ! (cd "$host" && "$tests/$1" --nocapture --test-threads 1 --exact "$2") 2>&1 | tee "$said"; then
        problems+=("$2 failed: $(basename "$start_logs")/$2.txt has why")
    elif ! grep -Fq 'test result: ok. 1 passed' "$said"; then
        problems+=("$2 is not among the checks of $1")
    elif grep -Fq 'skipped: DSA_' "$said"; then
        problems+=("$2 found no Android to look at and skipped")
    fi
    echo "::endgroup::"
}

# step <what it is> <command...>: something done between the checks, which later ones rely on.
step() {
    "${@:2}" || problems+=("$1: ${*:2} failed")
}

# start_android <number>: Android's start with its logs in a folder of their own.
start_android() {
    start_logs="$logs/start-$1"
    mkdir -p "$start_logs"
    export DSA_BOOTED_LOGS="$start_logs"
    # From this second on, so no line is lost while the reader starts.
    sudo journalctl -u dsa-hostd.service -f -o cat --since "@$(date +%s)" > "$start_logs/hostd.log" &
    journal=$!
    sudo systemctl start dsa-hostd.service || { problems+=("the service did not start"); return 1; }
    start_programs "$start_logs"
    follow_log "$start_logs/guest.log" "$start_logs/guest-errors.txt"
    dsa start --wait --timeout "$start_timeout" \
        || { problems+=("Android did not start (start $1)"); return 1; }
}

stop_android() {
    "$DSA_ADB" disconnect || true
    dsa stop --wait || problems+=("Android did not stop")
    stop_programs
    sudo kill "$journal" 2> /dev/null || true
    cp ~/.local/share/dsa/logs/*.log* "$start_logs/" 2> /dev/null || true
    # After this line the kernel's process ends the process it names, and Android may go on.
    while IFS= read -r line; do
        problems+=("a processor of the kernel stood still: $line")
    done < <(grep -ahsF 'hosted: a processor stands still:' "$start_logs"/android-console*.log* | head -5)
}

# Developer mode is off as Android ships it, so nothing of adb's may have run by now.
turn_developer_mode_on() {
    if grep -Fq 'adbd started' "$DSA_BOOTED_LOGS/guest.log"; then
        problems+=("adbd ran before developer mode was ever on")
    fi
    step "developer mode" dsa settings set developer-mode on
}

first_start() {
    start_android 1 || return 0
    turn_developer_mode_on
    # First, as it looks at how adb gets in for the first time.
    check system_screens fr34_settings_opens_with_a_large_title_that_folds_and_lists_its_rows_in_rounded_cards
    check overlays fr25_the_translation_package_is_laid_over_the_first_start
    check widgets fr12_a_placed_clock_widget_draws_on_the_real_image_and_ticks
    check media pr4_an_app_plays_sound_and_decodes_h264_and_aac_with_selinux_enforcing
    check media fr37_an_app_sees_no_widevine_before_it_is_installed
    check media fr35_su_is_hidden_while_root_elevation_is_off
    check media fr28_android_trusts_the_root_certificates_the_host_added
    check dns fr28_android_resolves_names_through_the_host
    check dns fr28_wifi_manager_and_the_connectivity_service_tell_of_the_hosts_connection_alike
    check resize fr4_resizing_a_real_app_watched_by_an_accessibility_client_shows_each_size_in_time_on_the_real_image
    check graphics pr3_the_cts_subset_and_a_gles_and_a_vulkan_app_render_in_task_windows_on_the_real_image
    check overlays fr32_google_apps_are_installed_from_the_mirror
    step "Widevine's installation" dsa drm widevine install --yes
    # Last, as the bug report it takes keeps every service of Android's busy.
    check resize fr4_the_collections_of_the_whole_start_are_measured_at_its_end
}

second_start() {
    start_android 2 || return 0
    # The user's adb has a key by now, so Android has it from its start on.
    check overlays fr25_fr32_the_google_apps_are_laid_over_the_next_start
    check media fr37_an_app_sees_widevine_at_l3_once_installed
    check media fr35_an_app_needs_approval_for_root
    check disk nfr9_data_lives_in_the_host_room
    check media fr35_su_goes_when_root_elevation_is_turned_off
    step "Widevine's removal" dsa drm widevine remove
    check overlays nfr1_litegapps_own_build_is_installed_for_the_measurements
}

third_start() {
    start_android 3 || return 0
    check media fr37_widevine_and_its_certificates_are_gone_after_the_removal
    check overlays nfr3_the_idle_time_with_google_apps_is_measured_on_the_booted_image
    check overlays nfr1_the_memory_with_google_play_and_one_app_window_is_measured_on_the_booted_image
}

# One start by turns for each of the two commits, after one that nobody looks at, in which a new Android
# makes what it makes once.
turns=3 rounds=3
resizes=(resize fr4_resizing_a_real_app_watched_by_an_accessibility_client_shows_each_size_in_time_on_the_real_image)
by_turns() {
    local turn which from round whole order
    grep -m1 'model name' /proc/cpuinfo | tee "$logs/cpu.txt"
    start_android first || return 0
    turn_developer_mode_on
    check "${resizes[@]}"
    stop_android
    for turn in $(seq "$turns"); do
        # Each is first as often as the other, but for one.
        order=(other this)
        if ((turn % 2 == 0)); then order=(this other); fi
        for which in "${order[@]}"; do
            from="$programs"
            if [[ "$which" == other ]]; then from="$against"; fi
            sudo install -m 0755 "$from"/{dsa-kernel,dsa-process} /usr/lib/dsa/bin/
            start_android "$turn-$which" || return 0
            whole="$start_logs"
            for round in $(seq "$rounds"); do
                # The app is displayed anew, which the check waits for.
                if ((round > 1)); then "$DSA_ADB" shell am force-stop com.android.settings || true; fi
                start_logs="$whole/round-$round"
                mkdir -p "$start_logs"
                check "${resizes[@]}"
            done
            start_logs="$whole"
            stop_android
        done
    done
}

if [[ -n "$against" ]]; then
    by_turns
    for problem in "${problems[@]}"; do echo "::notice::$problem"; done
    "$DSA_ADB" kill-server || true
    close_session
    python3 -I "$here/compare-resizes.py" "$logs" "$turns" "$rounds" > "$logs/compared.md" \
        || { cat "$logs/compared.md"; echo "::error::not every turn was measured"; exit 1; }
    tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}" < "$logs/compared.md"
    exit 0
fi

start_logs="$logs"
check overlays fr32_the_mirror_is_written_with_the_small_builds
first_start
# The whole computer's switch, so an administrator turns it on.
step "root elevation" sudo /usr/lib/dsa/bin/dsa settings set root-elevation on
stop_android
second_start
stop_android
third_start
stop_android

"$DSA_ADB" kill-server || true
close_session
sudo dmesg > "$logs/dmesg.txt" || true

# The measurements go on the job's page as well.
for report in "$logs"/start-*/{resize/resize,idle/idle-reclaim,memory/memory}.md; do
    if [[ -f "$report" ]]; then cat "$report" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"; fi
done

if [[ ${#problems[@]} -gt 0 ]]; then
    for problem in "${problems[@]}"; do echo "::error::$problem"; done
    exit 1
fi
echo "every check passed over three starts of Android"
