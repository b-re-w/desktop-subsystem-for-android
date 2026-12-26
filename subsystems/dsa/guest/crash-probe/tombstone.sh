#!/system/bin/sh
# Runs in Android as adb's shell user, beside dsa-crash-probe. The probe crashes with 161 threads and
# thousands of mappings, as system_server would, and Android has to write its whole tombstone.
# tombstoned, which takes it from crash_dump, waits 10 seconds for it once crash_dump asked, and then
# throws it away. (crash_dump ends itself too, 30 seconds after its start.) So a tombstone that takes
# longer is never there, and the crash report of Android's largest process is lost.
#
# Meanwhile what crash_dump does is written once a second, to tell time it ran, time it waited for a
# processor and time it waited for something else apart. Its stack and its call are written where the
# shell user may read them. That is done by this script as well, called with crash_dump's number, and
# it reads with the shell itself: a program for each file would take the time that is measured.
#
# Ends with 0 when the tombstone is whole.

# What this shell itself complains about is in the same place as what it says.
exec 2>&1
here=${0%/*}
threads=161

if [ -n "$1" ]; then
    while [ -d "/proc/$1" ]; do
        echo "watch: $EPOCHREALTIME crash_dump $1, load $(</proc/loadavg)"
        # Nanoseconds it ran, nanoseconds it waited for a processor, and how often it was given one.
        for part in schedstat syscall wchan stack stat; do
            echo "watch:   $part: $(<"/proc/$1/$part")"
        done
        while read -r line; do
            case "$line" in
                State* | *ctxt_switches*) echo "watch:   $line" ;;
            esac
        done < "/proc/$1/status"
        sleep 1
    done
    exit 0
fi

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
# Not a child of this shell: a child that ends breaks off a read that waits, as a signal's handler
# does with select() on any Linux, and the shell takes that for the end of what it reads.
probe=$("$here/dsa-crash-probe" >&2 & echo $!)

crashed=
requested=
written=
tombstone=
dumper=
watcher=
# Seconds without a line after which nothing more is expected.
patience=60
while read -r -p -t "$patience" line; do
    case "$line" in
        *" init "*crash_dump64* | *" libc "* | *" crash_dump64"* | *" tombstoned"*) echo "$line" ;;
    esac
    case "$line" in
        *"Fatal signal "*" in tid $probe "*) crashed=${line%% *} ;;
        *"received crash request for pid $probe"*) requested=${line%% *} ;;
        *" crash_dump64"*"performing dump of process $probe "*)
            # The time, then the number of the process that says it.
            set -f
            set -- $line
            set +f
            dumper=$2
            # A shell of its own. One that is only a copy of this one (in brackets, or a function)
            # sends the signal that ends it to all of this one's group, and so to this one.
            # Nor is it a child of this one, as above.
            watcher=$(sh "$0" "$dumper" >&2 & echo $!)
            ;;
        *"Tombstone written to: "*)
            name=${line##*Tombstone written to: }
            file=/data/tombstones/${name##*/}
            # Another program may have crashed as well. Android 17 names the parent in between.
            if grep -Eq "^pid: $probe, (ppid: [0-9]+, )?tid: $probe," "$file"; then
                written=${line%% *}
                tombstone=$file
                break
            fi
            ;;
        # crash_dump ended. Lines of other programs from before that may still come.
        *" init "*"(pid: ${dumper:-none} "*) patience=5 ;;
    esac
done
kill "$reader" $watcher 2>/dev/null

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
has=$(grep -Ec "^pid: $probe, (ppid: [0-9]+, )?tid: " "$tombstone")
calls=$(grep -c '^backtrace:' "$tombstone")
echo "$tombstone: $(wc -l < "$tombstone") lines, $has threads, the calls of $calls, $(grep '^memory map' "$tombstone")"
if [ "$has" -ne "$threads" ] || [ "$calls" -ne "$threads" ] || ! grep -q '^open files:' "$tombstone"; then
    echo "the tombstone of a program with $threads threads is not whole"
    tail -n 5 "$tombstone"
    exit 1
fi
echo "the tombstone is whole"
