"""Where a run's time on the wall goes, by the moments that a kernel with CONFIG_HOSTED_TEST_SPENT wrote down. In the guest, as
root:
  python3 times.py [-k FILE] runc --version          (runs it, and keeps the moments in FILE)
  python3 times.py -f FILE                           (those of an earlier run)
Every stretch between two moments is one thing: the most that anybody of the run was at then. So the parts add up to
the whole."""
import collections, subprocess, sys, time

ASKED = "/proc/hosted_times"
STEPS = ("copied host begins code file arguments passed old-memory old-thread mapped its-host its-begin its-code "
         "memory-goes files-go thread-goes process-goes heard").split()
CALLS = {0: "read", 1: "write", 3: "close", 7: "poll", 9: "mmap", 10: "mprotect", 11: "munmap", 13: "rt_sigaction",
         14: "rt_sigprocmask", 15: "rt_sigreturn", 23: "select", 24: "sched_yield", 28: "madvise", 35: "nanosleep", 56: "clone",
         57: "fork", 58: "vfork", 59: "execve", 61: "wait4", 131: "sigaltstack", 158: "arch_prctl", 202: "futex",
         228: "clock_gettime", 230: "clock_nanosleep", 231: "exit_group", 232: "epoll_wait", 234: "tgkill", 257: "openat",
         270: "pselect6", 281: "epoll_pwait", 435: "clone3", -1: "a touch of memory", -2: "something else"}
SLEEPS = {7, 23, 35, 61, 202, 230, 232, 270, 281}
# What counts more where several are at something: the program's own code, then the kernel's.
PROGRAM, INSIDE, OUTSIDE, STARTS, WOKEN, NOBODY = range(6)
TITLES = {PROGRAM: "the programs' own code", INSIDE: "the kernel's code, in their compartments",
          OUTSIDE: "the kernel's process, for what they asked", STARTS: "a task is made or begins, or a program does",
          WOKEN: "a task is woken and is not back in its program", NOBODY: "everybody sleeps"}


def call(number):
    return CALLS.get(number, f"call {number}")


class Task:
    def __init__(self, pid, at):
        self.pid, self.state, self.why, self.number, self.first = pid, STARTS, "made", -2, at
        self.slept = self.woken = None


def read(lines):
    frequency, lost = lines[0].split()[1:3]
    each = 1e6 / int(frequency)
    rows, last = [], 0.0
    for line in lines[1:]:
        at, pid, what, *words = line.split()
        unknown = at == "-"
        last = last if unknown else int(at) * each
        rows.append([last, int(pid), what, *map(int, words)])
        rows[-1][6] = rows[-1][6] * each if rows[-1][6] else None
    # Lines of two processors are as they took their places, and their counters differ a little.
    return sorted(rows, key=lambda row: row[0]), int(lost), sum(line.startswith("-") for line in lines)


def told(rows, lost, unknown, root):
    tasks, parts, detail = {}, collections.Counter(), collections.Counter()
    counts, waits, wakes, programs = collections.Counter(), [], [], []
    known = {root} if root else set()
    # By a thread the process it is of, when it woke others of its own since it slept last, and how soon it slept then.
    group, woke, slept_after, woke_others = {root: root}, {}, [], 0
    begun = ended = None
    for at, pid, what, a, b, c, since in rows:
        if what == "made" and pid in known:
            known.add(a)
            group[a] = b
            tasks[a] = Task(a, at)
            programs.append((at, a, "a thread" if b == pid or any(t[1] == b for t in programs) and a != b else "a process"))
        if pid not in known and not (what == "waking" and a in tasks):
            continue
        if begun is None:
            begun = ended = at
            tasks[pid] = Task(pid, at)
        # What was so until now.
        most = min(tasks.values(), key=lambda task: task.state, default=None)
        state = most.state if most else NOBODY
        parts[state] += at - ended
        why = most.why if most and state != NOBODY else ", ".join(sorted({t.why for t in tasks.values()})[:3])
        detail[state, why] += at - ended
        ended = at
        if what == "waking" and a in tasks and tasks[a].slept is not None:
            tasks[a].woken, tasks[a].state, tasks[a].why = at, WOKEN, f"woken from {call(tasks[a].number)}"
        if pid not in known:
            continue
        if what == "waking" and a in known:
            if group.get(a) == group.get(pid):
                woke.setdefault(pid, []).append(at)
            else:
                woke_others += 1
        elif what in ("switch", "exit") and pid in woke and (what == "exit" or b and not c):
            slept_after += [at - one for one in woke.pop(pid)]
        task = tasks.setdefault(pid, Task(pid, at))
        counts[what] += 1
        if what in ("enter", "begin"):
            if task.woken is not None:
                # The program's code ran from `since` on, or right until this call.
                back = since if since and since > task.woken else at
                wakes.append((back - task.woken, pid, call(task.number)))
                task.woken = None
            if what == "enter" or task.state not in (INSIDE, OUTSIDE):
                task.number = a
            task.state, task.why = (INSIDE if what == "enter" else OUTSIDE), call(task.number)
            task.asked = (b, c)
        elif what == "leave":
            task.state, task.why = OUTSIDE, call(task.number)
            counts["left for " + call(task.number)] += 1
        elif what in ("return", "end"):
            task.state, task.why = PROGRAM, "program"
        elif what == "stop":
            task.state, task.why = OUTSIDE, "stopped in its program"
        elif what == "step":
            name = STEPS[a]
            following = STEPS[a + 1] if a + 1 < len(STEPS) else "over"
            programs.append((at, pid, f"done with {name}"))
            task.state, task.why = (PROGRAM, "program") if name in ("begins", "its-begin") else (STARTS, following)
        elif what == "exec":
            programs.append((at, pid, "runs another program"))
        elif what == "switch" and b and not c:
            task.slept, task.state, task.why = at, NOBODY, f"{call(task.number)}"
        elif what == "exit":
            programs.append((at, pid, "ends"))
            tasks.pop(pid, None)
            if pid == root:
                break
        # It goes on behind its sleep.
        if what != "switch" and task.slept is not None:
            waits.append((at - task.slept, pid, call(task.number), getattr(task, "asked", (0, 0))))
            task.slept = None
    if begun is None:
        print("times: nothing of the run was written down")
        return
    whole = ended - begun
    print(f"times: {whole / 1000:.1f} ms in all, {len(rows)} moments, {lost} had no room, {unknown} at a time that was not known")
    for state, took in sorted(parts.items()):
        print(f"times: {took / 1000:8.1f} ms {100 * took / whole:4.0f}%  {TITLES[state]}")
        for (_, why), part in [one for one in detail.most_common() if one[0][0] == state][:8]:
            if part >= 50:
                print(f"times: {part / 1000:14.2f} ms  {why}")
    if wakes:
        took = sorted(one[0] for one in wakes)
        print(f"times: from a wake to the program's code: {len(took)} times, {took[len(took) // 2]:.0f} us in the middle, "
              f"{took[-1]:.0f} at the most, {sum(took) / 1000:.1f} ms together")
    if slept_after or woke_others:
        bounds = (5, 20, 50, 200, 1000)
        counted = [sum(low <= one < high for one in slept_after) for low, high in zip((0,) + bounds, bounds + (float("inf"),))]
        names = [f"{bound} us" for bound in bounds]
        print(f"times: a thread woke another one of its own program {len(slept_after)} times, and one of another program {woke_others}; "
              "after the first it slept itself within " + ", ".join(f"{name}: {count}" for name, count in zip(names, counted))
              + f", later: {counted[-1]}")
    print("times: counted: " + ", ".join(f"{name} {count}" for name, count in counts.most_common(24)))
    print("times: the longest sleeps, each with two of its call's arguments:")
    for took, pid, name, asked in sorted(waits, reverse=True)[:10]:
        print(f"times: {took / 1000:10.2f} ms  {pid} {name} {asked[0]:#x} {asked[1]:#x}")
    print("times: what began and ended, from the first moment on:")
    for at, pid, name in programs[:120]:
        print(f"times: {(at - begun) / 1000:10.2f} ms  {pid} {name}")


def main(words):
    keeps = None
    if words[:1] == ["-f"]:
        lines, root = open(words[1]).read().splitlines(), None
        root = int(lines.pop(0).split()[1])
    else:
        if words[:1] == ["-k"]:
            keeps, words = words[1], words[2:]
        open(ASKED, "w").write("1")
        began = time.perf_counter()
        try:
            child = subprocess.Popen(words, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            root = child.pid
            child.wait()
        finally:
            took = time.perf_counter() - began
            open(ASKED, "w").write("0")
        lines = open(ASKED).read().splitlines()
        # Gives the memory back.
        open(ASKED, "w").write("0")
        print(f"times: {' '.join(words)}: {took * 1000:.1f} ms for who started it")
        if keeps:
            open(keeps, "w").write(f"root {root}\n" + "\n".join(lines) + "\n")
    told(*read(lines), root)


main(sys.argv[1:])
