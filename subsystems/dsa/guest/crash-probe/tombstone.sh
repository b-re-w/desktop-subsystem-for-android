#!/system/bin/sh
# Runs in Android as adb's shell user, beside dsa-crash-probe. The probe crashes with 161 threads and
# thousands of mappings, as system_server would, and Android has to write its whole tombstone.
# tombstoned, which takes it from crash_dump, waits 10 seconds for it once crash_dump asked, and then
# throws it away. (crash_dump ends itself too, 30 seconds after its start.) So a tombstone that takes
# longer is never there, and the crash report of Android's largest process is lost.
#
# Meanwhile what crash_dump does is written once a second, to tell time it ran, time it waited for a
# processor and time it waited for something else apart. Its stack and its call are written where the
# shell user may read them.
#
# Ends with 0 when the tombstone is whole.

# What this shell itself complains about is in the same place as what it says.
exec 2>&1
here=${0%/*}
threads=161

# crash_dump of the process $1. It makes a copy of itself, which goes on after the first one ended.
watch_crash_dump() {
    dumper=
    while :; do
        if [ -z "$dumper" ] || [ ! -d "/proc/$dumper" ]; then
            dumper=$(pgrep -n -f "crash_dump64 $1 ")
        fi
        echo "watch: $EPOCHREALTIME crash_dump ${dumper:-is not there}, load $(cat /proc/loadavg 2>&1)"
        if [ -n "$dumper" ]; then
            # Nanoseconds it ran, nanoseconds it waited for a processor, and how often it was given one.
            for part in schedstat syscall wchan stack; do
                echo "watch:   $part: $(cat "/proc/$dumper/$part" 2>&1)"
            done
            grep -E '^State|ctxt_switches' "/proc/$dumper/status" 2>&1
            echo "watch:   stat: $(cat "/proc/$dumper/stat" 2>&1)"
        fi
        sleep 1
    done
}

# Milliseconds between two times of the log, "seconds.milliseconds".
between() {
    echo $(((${2%.*} - ${1%.*}) * 1000 + 1${2#*.} - 1${1#*.}))
}

# adb and the artifact it came from may not have kept that it is a program.
chmod 755 "$here/dsa-crash-probe"
from=$(date +%s)
# From before the crash on, whenever this begins to read. A coprocess: read -p reads from it.
logcat -v epoch -b all -T "$from.000" -s libc:F crash_dump64:V tombstoned:V init:I 2>/dev/null |&
reader=$!
"$here/dsa-crash-probe" &
probe=$!
watch_crash_dump "$probe" &
watcher=$!

crashed=
requested=
written=
tombstone=
while read -r -p -t 60 line; do
    case "$line" in
        *" init "*crash_dump64* | *" libc "* | *" crash_dump64"* | *" tombstoned"*) echo "$line" ;;
    esac
    case "$line" in
        *"Fatal signal "*" in tid $probe "*) crashed=${line%% *} ;;
        *"received crash request for pid $probe"*) requested=${line%% *} ;;
        *"Tombstone written to: "*)
            name=${line##*Tombstone written to: }
            file=/data/tombstones/${name##*/}
            # Another program may have crashed as well.
            if grep -q "^pid: $probe, tid: $probe," "$file"; then
                written=${line%% *}
                tombstone=$file
                break
            fi
            ;;
    esac
done
kill "$reader" "$watcher" 2>/dev/null

if [ -z "$tombstone" ]; then
    echo "a program with $threads threads crashed, and Android kept no tombstone of it: tombstoned waits 10 seconds"
    exit 1
fi
if [ -n "$crashed" ]; then
    echo "the tombstone was written $(between "$crashed" "$written") ms after the crash"
fi
if [ -n "$requested" ]; then
    echo "tombstoned had it $(between "$requested" "$written") ms after it was asked, and waits 10000 ms"
fi
# Each thread has its line and its calls, and the open files come last.
has=$(grep -c "^pid: $probe, tid: " "$tombstone")
calls=$(grep -c '^backtrace:' "$tombstone")
echo "$tombstone: $(wc -l < "$tombstone") lines, $has threads, the calls of $calls, $(grep '^memory map' "$tombstone")"
if [ "$has" -ne "$threads" ] || [ "$calls" -ne "$threads" ] || ! grep -q '^open files:' "$tombstone"; then
    echo "the tombstone of a program with $threads threads is not whole"
    tail -n 5 "$tombstone"
    exit 1
fi
echo "the tombstone is whole"
