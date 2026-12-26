"""Lays out where the time of Android's start went, from the record Android wrote of it.

    uv run scripts/boot-record.py [--least <ms>] [--processes <count>] [log file ...]

With no file it runs `dsa logcat -d -b all`, which prints what Android's log holds now. Android
keeps its log in memory, so read the record soon after the start; a file saved from that command
can be named instead.

The record is off. To have one, add `androidboot.hardware.dsa_boot_trace=1` to `kernel_cmdline` in
the service's configuration, restart DSA, and open an app: the record ends with the first app that
is on the screen.

First come the stages of the start, each ending at an event Android writes itself, from the
kernel's own start to the first app: how long it took, how long all processes together ran their
own code and the kernel, how many processors that kept busy, and the processes that ran most.
These times come in steps of 10 ms.

Then come the steps of the zygote and of system_server in the order they began, a step inside a
step further in. Each is split into the time its thread ran its own code, the time it ran in the
kernel (in steps of 10 ms), and the rest, which it waited for another thread, another process or a
file. The page faults and those that read a file follow. A step whose tag ends in "Async" ran
beside the main thread.
"""

import argparse
import re
import subprocess
import sys
from dataclasses import dataclass, field

LINE = re.compile(r"BootRecord\s*(?:\(\s*\d+\))?\s*: (stage|process|ended|step) (.*)$")
VALUE = re.compile(r"(\w+)=(\S+) ?")


@dataclass
class Entry:
    name: str
    values: dict

    def number(self, key: str) -> float:
        return float(self.values.get(key, 0))


@dataclass
class Stage(Entry):
    processes: list = field(default_factory=list)


def read(lines) -> tuple[list[Stage], list[Entry]]:
    """The stages and the steps of the record in `lines`."""
    stages, steps = [], []
    for line in lines:
        found = LINE.search(line.rstrip())
        if not found:
            continue
        kind, rest = found.groups()
        values = {}
        while value := VALUE.match(rest):
            values[value[1]] = value[2]
            rest = rest[value.end():]
        if kind == "stage":
            stages.append(Stage(rest, values))
        elif kind == "step":
            steps.append(Entry(rest, values))
        elif stages:
            stages[-1].processes.append(Entry(rest if kind == "process" else "(ended since)", values))
    # A step is written as it ends, so one that holds others comes after them.
    steps.sort(key=lambda step: (step.number("at"), step.number("level")))
    return stages, steps


def tables(stages, steps, least=5.0, processes=6) -> list[str]:
    out = []
    if stages:
        out.append(f"{'ends at':>9} {'took':>8} {'own':>8} {'kernel':>8} {'busy':>5}  stage, up to")
    for stage in stages:
        took, own, kernel = (stage.number(key) for key in ("ms", "own", "kernel"))
        busy = (own + kernel) / took if took else 0
        out.append(f"{stage.number('at'):9.0f} {took:8.0f} {own:8.0f} {kernel:8.0f} {busy:5.1f}  {stage.name}")
        most = sorted(stage.processes, key=lambda p: -(p.number("own") + p.number("kernel")))
        for process in most[:processes]:
            out.append(f"{'':18} {process.number('own'):8.0f} {process.number('kernel'):8.0f} {'':5}"
                       f"    {process.name}, faults {process.number('faults'):.0f}")
    if steps:
        out += ["", f"{'began at':>9} {'took':>8} {'own':>8} {'kernel':>8} {'waited':>8} {'faults':>7} "
                    f"{'read':>5}  step (of {least:g} ms or more)"]
    for step in steps:
        took, ran = step.number("ms"), step.number("ran")
        if took < least:
            continue
        # The kernel's time comes in steps of 10 ms, and may so be more than the thread ran at all.
        kernel = min(step.number("kernel"), ran)
        out.append(f"{step.number('at'):9.0f} {took:8.1f} {ran - kernel:8.1f} {kernel:8.1f} "
                   f"{max(took - ran, 0):8.1f} {step.number('faults'):7.0f} {step.number('disk'):5.0f}  "
                   f"{'  ' * int(step.number('level'))}{step.name} [{step.values.get('tag', '')}]")
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--least", type=float, default=5.0, help="leave out steps shorter than this many ms")
    parser.add_argument("--processes", type=int, default=6, help="how many processes to show for a stage")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args()
    lines = []
    for name in args.files:
        with open(name, encoding="utf-8", errors="replace") as file:
            lines += file
    if not args.files:
        done = subprocess.run(["dsa", "logcat", "-d", "-b", "all"], capture_output=True, text=True,
                              encoding="utf-8", errors="replace")
        if done.returncode != 0:
            print(f"dsa logcat failed: {done.stderr.strip()}", file=sys.stderr)
            return 1
        lines = done.stdout.splitlines()
    out = tables(*read(lines), args.least, args.processes)
    if not out:
        print("the log holds no record of Android's start: it is on only with "
              "androidboot.hardware.dsa_boot_trace=1 in kernel_cmdline", file=sys.stderr)
        return 1
    print("\n".join(out))
    return 0


if __name__ == "__main__":
    sys.exit(main())
