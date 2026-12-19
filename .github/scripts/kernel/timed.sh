#!/usr/bin/env bash
# timed.sh <seconds> <command> [argument...]: `timeout` for a kernel in a Windows process. One
# that is still running after that many seconds says where each of its threads is before it is
# stopped, and this ends with 124 as `timeout` does. A stop that happens once in many runs can
# be looked at only where it happened.
#
# For each thread: its registers, the memory the code it runs is in (its "AllocationBase" is
# where the kernel starts, if it is the kernel's code), its calls as far as Windows knows them,
# and what is on its stack, where the kernel's own calls are.
set -u
seconds=$1
shift
debugger="/c/Program Files (x86)/Windows Kits/10/Debuggers/x64/cdb.exe"
# On ARM64 Windows the debugger is ARM64's, and the code's address and stack are pc and sp.
pc=rip sp=rsp
if [ "${PROCESSOR_ARCHITECTURE:-}" = ARM64 ]; then
  debugger="/c/Program Files (x86)/Windows Kits/10/Debuggers/arm64/cdb.exe"
  pc=pc sp=sp
fi

# A command in the background reads nothing unless it is given what this reads.
"$@" <&0 &
child=$!
for ((i = 0; i < seconds * 5; i++)); do
  if ! kill -0 "$child" 2> /dev/null; then
    wait "$child"
    exit $?
  fi
  sleep 0.2
done

of=$(cat "/proc/$child/winpid" 2> /dev/null || true)
# The command may be one that starts the kernel's process.
others=$(tasklist //FI "IMAGENAME eq dsx-process-kernel.exe" //FO CSV //NH 2> /dev/null | tr -d '"\r' | cut -d, -f2 | grep -x '[0-9]*' || true)
echo "still running after $seconds seconds"
for process in $(printf '%s\n' "$of" "$others" | sort -u); do
  echo "== the threads of process $process"
  # What is to be done for each thread takes the rest of its line, so quitting is a line of
  # its own: after it on the same line it would end the look with the first thread.
  printf '%s\nq\n' "~*e .echo == thread; r; !vprot @$pc; k 20; dps @$sp L100; .echo" \
    | MSYS_NO_PATHCONV=1 timeout 60 "$debugger" -pv -p "$process" 2>&1 | head -n 3000 || true
done
taskkill //F //T //PID "$of" > /dev/null 2>&1 || true
wait "$child" 2> /dev/null
exit 124
