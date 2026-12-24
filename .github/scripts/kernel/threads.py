"""What the threads of a kernel that hangs, and of its guest processes, are doing.

    sudo python3 -I threads.py <process>...

linux-guest.sh runs it for a run that did not end, before it ends it. It says of each process:

- what each guest thread asks the kernel and is answered, one after the other for a moment: a thread
  that goes round for ever shows what it goes round in, and one that waits shows what for;
- how the host has the memory that those requests name;
- where each guest thread and each processor of the kernel is, a few times, with the registers.

The first two only read. The last stops a thread for a moment, so it comes last.
"""

import collections
import ctypes
import os
import platform
import re
import struct
import subprocess
import sys
import time

ARM = platform.machine() == "aarch64"
FUTEX = 98 if ARM else 202
PAGE = os.sysconf("SC_PAGE_SIZE")
HERE = os.path.dirname(os.path.abspath(__file__))
CHANNEL = os.path.join(HERE, "../../../dsx/syscall/channel.rs")
# Where the caller's word of sleep is in a channel, which it waits at, and the words behind it.
CALLER_ASLEEP = 8
WORDS = 9
SLOT = struct.Struct("<IIII%dQ" % WORDS)

SEIZE, INTERRUPT, GETREGSET, CONT, DETACH = 0x4206, 0x4207, 0x4204, 7, 17
STOPPED_BY_US = 128
ALL_THREADS = 0x40000000
REGISTERS = (
    ["x%d" % at for at in range(31)] + ["sp", "pc", "pstate"]
    if ARM
    else "r15 r14 r13 r12 rbp rbx r11 r10 r9 r8 rax rcx rdx rsi rdi orig_rax rip cs eflags rsp ss "
    "fs_base gs_base ds es fs gs".split()
)
PC, FRAME = ("pc", "x29") if ARM else ("rip", "rbp")


class Vector(ctypes.Structure):
    _fields_ = [("base", ctypes.c_void_p), ("length", ctypes.c_size_t)]


def names():
    """The channel's states, requests and replies by number, as channel.rs has them."""
    with open(CHANNEL, encoding="utf-8") as source:
        found = re.findall(r"^const ([A-Z_]+): u32 = (\d+);", source.read(), re.M)
    kinds = [{}, {}, {}]
    kind = 0
    for name, number in found:
        # The requests begin with START, the replies with RETURN and the states with IDLE.
        kind = {"RETURN": 1, "IDLE": 2}.get(name, kind)
        # Two replies are written before the first request.
        into = 1 if name in ("WANT_STATE", "SET_STATE") else kind
        kinds[into][int(number)] = name
    return kinds


def read(path):
    try:
        with open(path, "rb") as file:
            return file.read().decode(errors="replace").strip()
    except OSError:
        return ""


def threads(process):
    try:
        return sorted(int(thread) for thread in os.listdir("/proc/%d/task" % process))
    except OSError:
        return []


class Process:
    def __init__(self, number):
        self.number = number
        self.memory = os.open("/proc/%d/mem" % number, os.O_RDONLY)
        self.map()

    def map(self):
        self.maps = []
        for line in read("/proc/%d/maps" % self.number).splitlines():
            part = line.split(None, 5)
            start, end = (int(at, 16) for at in part[0].split("-"))
            path = part[5] if len(part) > 5 else ""
            self.maps.append((start, end, part[1], int(part[2], 16), path))

    def at(self, address):
        return next((it for it in self.maps if it[0] <= address < it[1]), None)

    def bytes(self, address, length):
        try:
            return os.pread(self.memory, length, address)
        except (OSError, OverflowError):
            return b""

    def words(self, address, count):
        got = self.bytes(address, count * 8)
        return struct.unpack("<%dQ" % count, got) if len(got) == count * 8 else None

    def where(self, address):
        """`address` as the function of the file it is in, or as it is."""
        found = self.at(address)
        if not found:
            return "%#x (nothing there)" % address
        start, _, access, offset, path = found
        if not path.startswith("/"):
            return "%#x (%s%s)" % (address, access, " " + path if path else "")
        return "%#x %s" % (address, function(path, address - start + offset))


def segments(path):
    """Where each part of an ELF file is in the file, and where its symbols have it."""
    try:
        with open(path, "rb") as file:
            head = file.read(64)
            if head[:4] != b"\x7fELF":
                return []
            (at,) = struct.unpack_from("<Q", head, 32)
            size, count = struct.unpack_from("<HH", head, 54)
            file.seek(at)
            table = file.read(size * count)
    except (OSError, struct.error):
        return []
    parts = []
    for one in range(count):
        kind, _, offset, address, _, length = struct.unpack_from("<IIQQQQ", table, one * size)
        if kind == 1:
            parts.append((offset, length, address))
    return parts


KNOWN = {}


def function(path, offset):
    if (path, offset) in KNOWN:
        return KNOWN[path, offset]
    name = os.path.basename(path)
    said = "%s, byte %#x" % (name, offset)
    for start, length, address in segments(path):
        if start <= offset < start + length:
            symbol = offset - start + address
            said = "%s %#x" % (name, symbol)
            try:
                found = subprocess.run(
                    ["llvm-symbolizer", "--obj=" + path, "--no-inlines", hex(symbol)],
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
                said += " " + " ".join(found.stdout.split("\n")[:2])
            except (OSError, subprocess.SubprocessError):
                pass
            break
    KNOWN[path, offset] = said
    return said


def channels(process):
    """The channel of each thread that waits at one within a second."""
    found = {}
    end = time.monotonic() + 1
    while time.monotonic() < end:
        waiting = [thread for thread in threads(process) if thread not in found]
        if not waiting:
            break
        for thread in waiting:
            part = read("/proc/%d/task/%d/syscall" % (process, thread)).split()
            if len(part) > 3 and part[0] == str(FUTEX):
                word = int(part[1], 16)
                if word % PAGE == CALLER_ASLEEP and int(part[3], 16) == 1:
                    found[thread] = word - CALLER_ASLEEP
    return found


def said(kinds, now):
    state, kind, words = now[0], now[3], now[4:]
    requests, replies, states = kinds
    name = states.get(state, "state %d" % state)
    # What the words are is what was written last: the request until there is an answer.
    of = requests if name in ("CALLED", "TAKEN") else replies
    return "%s %s %s" % (name, of.get(kind, "kind %d" % kind), " ".join(map(hex, words)))


def follow(process, thread, at, kinds):
    """What goes over the channel at `at` in a fifth of a second."""
    seen, last = [], None
    end = time.monotonic() + 0.2
    while time.monotonic() < end:
        got = process.bytes(at, SLOT.size)
        if len(got) != SLOT.size:
            break
        now = SLOT.unpack(got)
        # Who sleeps is no part of what is said.
        now = (now[0], 0, 0) + now[3:]
        if now != last:
            seen.append(now)
            last = now
    print("thread %d: its channel changed %d times in 0.2 s (a change may be missed, and one read "
          "as it is written is half the one before)" % (thread, max(len(seen) - 1, 0)))
    often = collections.Counter(seen)
    for now, count in often.most_common(12):
        print("  %6d x %s" % (count, said(kinds, now)))
    if len(seen) > 1:
        print("  the last ones, in order:")
        for now in seen[-24:]:
            print("    " + said(kinds, now))
    requests = kinds[0]
    for now in often:
        if kinds[2].get(now[0]) not in ("CALLED", "TAKEN"):
            continue
        kind, words = requests.get(now[3]), now[4:]
        if kind in ("MEMORY", "REFUSED"):
            yield words[0]
        elif kind in ("SYSCALL", "BROKE") and words[0] == FUTEX:
            yield words[1]
            yield words[5]


def memory(process, addresses):
    process.map()
    # A tag in the address (ARM64's top byte) is no part of where the memory is.
    for page in sorted({(at & ((1 << 56) - 1)) & -PAGE for at in addresses}):
        found = process.at(page)
        if found:
            start, end, access, offset, path = found
            print("  %#x is in %#x-%#x %s %#x %s" % (page, start, end, access, offset, path))
        elif page:
            print("  the host has nothing at %#x" % page)


LIBC = ctypes.CDLL(None, use_errno=True)
LIBC.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
LIBC.ptrace.restype = ctypes.c_long


def trace(request, thread, address=None, data=None):
    return LIBC.ptrace(request, thread, address, data) == 0


def stopped(thread, signals):
    """Waits until the thread stops for us, with its signals passed on. False when it does not."""
    end = time.monotonic() + 1
    while time.monotonic() < end:
        try:
            got, status = os.waitpid(thread, ALL_THREADS | os.WNOHANG)
        except OSError:
            return False
        if not got:
            time.sleep(0.0005)
            continue
        if not os.WIFSTOPPED(status):
            return False
        if status >> 16 == STOPPED_BY_US:
            return True
        signal = os.WSTOPSIG(status)
        signals[signal] += 1
        trace(CONT, thread, None, signal)
    return False


def registers(thread):
    room = ctypes.create_string_buffer(len(REGISTERS) * 8)
    vector = Vector(ctypes.addressof(room), len(room))
    # 1 names the general registers.
    if not trace(GETREGSET, thread, 1, ctypes.addressof(vector)):
        return None
    return dict(zip(REGISTERS, struct.unpack("<%dQ" % len(REGISTERS), room.raw)))


def stack(process, now):
    """Where the thread is, and where each function it is in was called, by the frame pointers."""
    at, frame = [now[PC]], now[FRAME]
    if ARM:
        at.append(now["x30"])
    while len(at) < 32 and frame and frame % 8 == 0:
        words = process.words(frame, 2)
        if not words or not words[1]:
            break
        if at[-1] != words[1]:
            at.append(words[1])
        if words[0] <= frame:
            break
        frame = words[0]
    return at


def places(process, thread, deep):
    """Where the thread is, 20 times in a tenth of a second."""
    name = read("/proc/%d/task/%d/comm" % (process.number, thread))
    if not trace(SEIZE, thread):
        print("thread %d (%s): the host lets nobody follow it: %s"
              % (thread, name, os.strerror(ctypes.get_errno())))
        return
    signals, seen, last = collections.Counter(), collections.Counter(), None
    try:
        for _ in range(20):
            if not trace(INTERRUPT, thread) or not stopped(thread, signals):
                print("thread %d (%s) did not stop" % (thread, name))
                return
            now = registers(thread)
            if now:
                last = now
                seen[tuple(stack(process, now)) if deep else (now[PC],)] += 1
            trace(CONT, thread)
            time.sleep(0.005)
    finally:
        # Only a thread that stands can be let go of. One that does not is when this program ends.
        if trace(INTERRUPT, thread) and stopped(thread, signals):
            trace(DETACH, thread)
    print("thread %d (%s):" % (thread, name))
    process.map()
    for at, count in seen.most_common(6):
        print("  %3d x %s" % (count, process.where(at[0])))
        for caller in at[1:]:
            # The call is before the place it returns to.
            print("        from " + process.where(caller - 1))
    if signals:
        print("  signals meanwhile: "
              + ", ".join("%d of number %d" % (count, signal) for signal, count in signals.items()))
    if last and not deep:
        print("  its registers: " + " ".join("%s=%#x" % it for it in last.items()))


def main():
    kinds = names()
    found = []
    for number in map(int, sys.argv[1:]):
        try:
            found.append((Process(number), read("/proc/%d/comm" % number)))
        except OSError as error:
            print("process %d: %s" % (number, error))
    guests = [process for process, name in found if name.startswith("dsx-process-hos")]
    kernels = [process for process, name in found if name.startswith("dsx-process-ker")]
    for process in guests:
        print("== what the threads of process %d ask" % process.number)
        named = []
        waits = channels(process.number)
        for thread, at in waits.items():
            named.extend(follow(process, thread, at, kinds))
        for thread in threads(process.number):
            if thread not in waits:
                print("thread %d waited for no answer within a second" % thread)
        memory(process, named)
    for process in kernels:
        print("== where the processors of the kernel in process %d are" % process.number)
        for thread in threads(process.number):
            name = read("/proc/%d/task/%d/comm" % (process.number, thread))
            if thread == process.number or name.startswith("kernel "):
                places(process, thread, True)
    for process in guests:
        print("== where the threads of process %d are" % process.number)
        for thread in threads(process.number):
            places(process, thread, False)


main()
