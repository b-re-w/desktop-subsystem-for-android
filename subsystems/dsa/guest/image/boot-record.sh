#!/system/bin/sh
# Records where the time of each stage of Android's start goes. init runs it only when
# androidboot.hardware.dsa_boot_trace=1 is on the kernel command line (dsa-trace.rc).
#
# Android writes the end of each stage in its event log. logcat waits for them there. As one
# comes, awk reads once what every process has run so far, and writes to Android's log, under the
# tag BootRecord, one line for the stage and one for each process that ran 10 ms or more in it.
# scripts/boot-record.py lays them out. Each end is also a line "spent at <event>" in the
# kernel's messages, for a kernel program made to be tested; "<0>" shows it at every console level.
#
# The parts of the first app's opening follow each other in tenths of a second, and what such a kernel
# tells at a mark takes longer. So "spent noted at <event>" has it keep its numbers there, and tell them
# when the app is on the screen: from the app's activity, its process, the process's first word to the
# system, and the ends of onCreate and onResume.
#
# It ends when the first app that starts after the boot animation is on the screen.
#
# Its two arguments, the folder of the processes and the kernel's messages, are for its test.

{
    logcat -b events -v tag -s boot_progress_start boot_progress_preload_start \
        boot_progress_preload_end boot_progress_system_run boot_progress_pms_start \
        boot_progress_pms_system_scan_start boot_progress_pms_data_scan_start \
        boot_progress_pms_scan_end boot_progress_pms_ready boot_progress_ams_ready \
        boot_progress_enable_screen wm_boot_animation_done wm_create_activity \
        am_proc_start am_proc_bound wm_on_create_called wm_on_resume_called \
        wm_activity_launch_time &
    echo "logcat $!"
    wait
} | awk -v proc="${1:-/proc}" -v kmsg="${2:-/dev/kmsg}" '
# What each process has run since the last stage. Times are in ticks of 10 ms.
function record(stage,    line, file, now, n, f, rest, at, name, pid, ran, sys, minor, major,
                own, kernel, others_own, others_kernel, all_own, all_kernel) {
    file = proc "/uptime"
    getline line < file
    close(file)
    split(line, f, " ")
    now = f[1] * 1000

    file = proc "/stat"
    getline line < file
    close(file)
    split(line, f, " ")
    all_own = f[2] + f[3]
    all_kernel = f[4] + f[7] + f[8]
    printf "stage at=%d ms=%d own=%d kernel=%d %s\n", now, now - was, \
        (all_own - was_own) * 10, (all_kernel - was_kernel) * 10, stage
    others_own = all_own - was_own
    others_kernel = all_kernel - was_kernel
    was = now
    was_own = all_own
    was_kernel = all_kernel

    # A process that ends meanwhile has no file any more, and cat goes on with the next.
    file = "cat " proc "/[0-9]*/stat 2>/dev/null"
    while ((file | getline line) > 0) {
        # The name stands in parentheses, and may hold spaces and parentheses itself.
        rest = line
        while ((n = index(rest, ") ")) > 0)
            rest = substr(rest, n + 2)
        at = index(line, "(")
        name = substr(line, at + 1, length(line) - length(rest) - at - 2)
        split(rest, f, " ")
        # Its start tells it from an earlier process with the same number.
        pid = substr(line, 1, at - 2) + 0
        n = pid " " f[20]
        ran = f[12]; sys = f[13]; minor = f[8]; major = f[10]
        own = ran - ran_before[n]
        kernel = sys - sys_before[n]
        others_own -= own
        others_kernel -= kernel
        if (own + kernel > 0)
            printf "process at=%d pid=%d own=%d kernel=%d faults=%d disk=%d %s\n", now, pid, \
                own * 10, kernel * 10, minor - minor_before[n], major - major_before[n], name
        ran_before[n] = ran; sys_before[n] = sys
        minor_before[n] = minor; major_before[n] = major
    }
    close(file)
    # What ran and has ended since.
    if (others_own + others_kernel > 0)
        printf "ended at=%d own=%d kernel=%d\n", now, (others_own > 0 ? others_own : 0) * 10, \
            (others_kernel > 0 ? others_kernel : 0) * 10
    fflush()
}

/^logcat / { logcat = $2; next }

# A line of the events is "I/<name>: <values>".
/^I\// {
    event = $1
    sub(/^I\//, "", event)
    sub(/ *:$/, "", event)
    if (event ~ /^(am_proc_|wm_on_)/) {
        # Of the app that is opened, by the name of its process or the number of its activity.
        its = event ~ /^am_/ ? index($0, "," app ",") + index($0, "," app "]") : index($0, "[" activity ",")
        if (started && !(event in noted) && its) {
            noted[event] = 1
            print "<0>spent noted at " $0 > kmsg
            fflush(kmsg)
        }
        next
    }
    if (event == "wm_create_activity" || event == "wm_activity_launch_time") {
        # The apps of the start itself are a part of its stages.
        if (!shown || (event == "wm_create_activity") == started)
            next
        started = 1
    }
    if (event == "wm_create_activity") {
        # "[0,<activity>,<task>,<package>/<class>,..."
        split($0, f, ",")
        activity = f[2]
        app = f[4]
        sub(/\/.*/, "", app)
    }
    print (event == "wm_create_activity" ? "<0>spent noted at " : "<0>spent at ") $0 > kmsg
    fflush(kmsg)
    record(event)
    if (event == "wm_boot_animation_done")
        shown = 1
    if (event == "wm_activity_launch_time")
        exit
}

# logcat would wait for the next event for ever.
END { if (logcat) system("kill " logcat) }
' | log -t BootRecord
