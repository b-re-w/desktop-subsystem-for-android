"""Compares what against.sh timed: compare-costs.py <its folder>.

Each round has a median of each line. "median" is the median of those, and "least" the least of them. Many
lines have two kinds of rounds: those where the host's kernel had a processor free at once, and those that
waited for a turn on one, a millisecond or two. The least tells what the work itself takes, and "slower"
in how many rounds this commit took longer than the other one in the same round.
"""

import re
import statistics
import sys
from pathlib import Path

ROW = re.compile(r"cost: (.+?)\s{2,}(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+\d+%")
BUSY = re.compile(r"measured, round (\d+): (.+): (\d+) ns")


def rows(text):
    """Each line of the table with its median. A line that goes on from another one has its name too."""
    found, last, seen = {}, "", {}
    for line in text.splitlines():
        row = ROW.search(line)
        if not row:
            continue
        name = row[1]
        if name.startswith("..."):
            name = f"{last} {name}"
        else:
            last = name
        # The same words may come twice, once for each kind of thread.
        seen[name] = seen.get(name, 0) + 1
        if seen[name] > 1:
            name = f"{name} ({seen[name]})"
        found[name] = int(row[3])
    return found


def read(folder, which):
    """By name, the value of each round."""
    values = {}
    for path in sorted(folder.glob(f"{which}-[0-9]*.txt")):
        for name, value in rows(path.read_text("utf-8", "replace")).items():
            values.setdefault(name, []).append(value)
    for path in sorted(folder.glob(f"{which}-busy-*.txt")):
        for _, name, value in BUSY.findall(path.read_text("utf-8", "replace")):
            values.setdefault(name, []).append(int(value))
    return values


def main():
    folder = Path(sys.argv[1])
    other, this = read(folder, "other"), read(folder, "this")
    print("| | other, median us | this | | other, least us | this | | slower |")
    print("|---|---|---|---|---|---|---|---|")
    for name, ours in this.items():
        theirs = other.get(name)
        if not theirs:
            print(f"| {name} | | {statistics.median(ours) / 1000:.2f} | | | {min(ours) / 1000:.2f} | | |")
            continue
        cells = []
        for value in (statistics.median, min):
            before, after = value(theirs), value(ours)
            change = f"{(after / before - 1) * 100:+.0f}%" if before else ""
            cells += [f"{before / 1000:.2f}", f"{after / 1000:.2f}", change]
        pairs = list(zip(theirs, ours))
        slower = sum(after > before for before, after in pairs)
        print(f"| {name} | {' | '.join(cells)} | {slower} of {len(pairs)} |")


main()
