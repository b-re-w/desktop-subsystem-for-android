"""Compares the resizes that check-android.sh timed by turns with two commits' programs on one computer:

    compare-resizes.py <the logs> <turns> <rounds of each turn>

Each start has a folder start-<turn>-<this|other>, with the words of each round's check, Android's log and
the console of the kernel's process. A resize that meets a garbage collection of system_server takes far
longer than the others, and few do. So all the resizes of a commit are put together, and beside them stands
what a collection took and what the changes of a page that it moved did. It ends with 1 when a round is
missing or has no table.
"""

import re
import statistics
import sys
from pathlib import Path

ROW = re.compile(r"\| (\d+x\d+) \| (\d+) \| ")
COLLECTION = re.compile(r"I system_server: .*GC freed.* total ([\d.]+)(ms|s)\b")
COPIES = re.compile(
    r"pages copied for thread \d+ \(host \d+\): (\d+) of its own, .*?"
    r"the process applied \d+ changes in \d+ passes in (\d+) us"
)
# A burst with fewer pages is no collection of a large heap.
MANY = 1000
LIMIT = 150


def text(path):
    return path.read_text("utf-8", "replace") if path.is_file() else ""


def nearest(values, part):
    """The value below which `part` of a hundred of `values` lie, by the nearest rank."""
    ordered = sorted(values)
    return ordered[max(1, -(-len(ordered) * part // 100)) - 1]


def main():
    logs, turns, rounds = Path(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
    print("### Resizes with two commits' programs, by turns on one computer\n")
    print(text(logs / "cpu.txt").strip() or "The processor is not known.")
    print("\n| | the other | this |\n|---|---|---|")
    found, missing = {}, []
    for which in ("other", "this"):
        took, worst, collections, pages, applying = [], [], [], 0, 0
        for turn in range(1, turns + 1):
            start = logs / f"start-{turn}-{which}"
            for one in range(1, rounds + 1):
                said = "".join(text(path) for path in sorted((start / f"round-{one}").glob("*.txt")))
                sizes = [int(row[1]) for row in ROW.findall(said)]
                if not sizes:
                    missing.append(f"turn {turn} of {which}, round {one}")
                    continue
                took += sizes
                worst.append(max(sizes))
            for number, unit in COLLECTION.findall(text(start / "guest.log")):
                collections.append(float(number) * (1000 if unit == "s" else 1))
            for path in sorted(start.glob("android-console*.log*")):
                for own, us in COPIES.findall(text(path)):
                    if int(own) >= MANY:
                        pages += int(own)
                        applying += int(us)
        found[which] = [
            ("resizes", len(took)),
            ("median, ms", f"{statistics.median(took):.0f}" if took else "-"),
            ("95th percentile, ms", nearest(took, 95) if took else "-"),
            ("99th percentile, ms", nearest(took, 99) if took else "-"),
            (f"over {LIMIT} ms", sum(one > LIMIT for one in took)),
            ("the longest of each round, ms", ", ".join(map(str, worst)) or "-"),
            ("collections of system_server", len(collections)),
            ("median of them, ms", f"{statistics.median(collections):.0f}" if collections else "-"),
            ("pages they moved", pages),
            ("the changes of each page, us", f"{applying / pages:.1f}" if pages else "-"),
        ]
    for (name, other), (_, this) in zip(found["other"], found["this"]):
        print(f"| {name} | {other} | {this} |")
    if missing:
        print(f"\nNot measured: {'; '.join(missing)}.")
    return 1 if missing else 0


sys.exit(main())
