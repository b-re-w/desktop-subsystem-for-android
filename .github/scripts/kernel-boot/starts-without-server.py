# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Says how starts of Android went that had nobody to ask for a piece of the system's disk.

    uv run starts-without-server.py <logs> <table> <kind>

<logs> is what start-in-pieces.sh left there, and <table> what dsa-release whose-pieces wrote of the files.
Each start gets a line: how long it took, how many of the pieces it asked for were not there, and who waited.
Below are the files that those pieces are of. A piece of several files counts for each. What it writes is
Markdown for the run's summary.
"""

import re
import sys
from collections import Counter
from pathlib import Path


def files_of(table):
    """The files of each piece, and whether each file is an app's."""
    by_piece, apps = {}, set()
    for line in table.read_text(encoding="utf-8").splitlines()[1:]:
        path, _, _, _, what, places = line.split("\t")
        if what == "app":
            apps.add(path)
        for place in filter(None, places.split(",")):
            start, end = map(int, place.split("-"))
            for piece in range(start, end):
                by_piece.setdefault(piece, []).append(path)
    return by_piece, apps


def lines(path):
    return path.read_text(encoding="utf-8", errors="replace").splitlines() if path.exists() else []


def missing(logs, name):
    here = (logs / f"here-{name}").read_bytes()
    asked = {int(line) for line in lines(logs / f"asked-{name}.txt")}
    return sorted(piece for piece in asked if not here[piece // 8] >> piece % 8 & 1)


def most(counter, count):
    return ", ".join(f"{name} {number}" for name, number in counter.most_common(count)) or "none"


def main():
    logs, table, kind = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    by_piece, apps = files_of(table)
    all_files, stood = Counter(), 0
    print(f"\n#### Starts without a server, {kind}\n")
    print("| start | Active | news of the start given | Settings drew | pieces not there | of no app"
          " | who waited | ANR | crashes |")
    print("|---|---|---|---|---|---|---|---|---|")
    results = [line.split("\t") for line in lines(logs / "starts.tsv")]
    for name, what, active, idle, drew in results:
        stood += active == "no"
        gone = missing(logs, name)
        of_no_app = [piece for piece in gone if any(file not in apps for file in by_piece.get(piece, ["?"]))]
        for piece in gone:
            all_files.update(by_piece.get(piece, ["?"]))
        waits = Counter(found[1] for line in lines(logs / f"service-{name}.txt")
                        if (found := re.search(r"Android's (.+) \(process \d+\) waits for a part", line)))
        log = lines(logs / f"logcat-{name}.txt")
        stopped = Counter(found[1] for line in log if (found := re.search(r"ANR in (\S+)", line)))
        crashed = Counter(found[1] for line in log
                          if (found := re.search(r"Fatal signal .* pid \d+ \((.+?)\)", line)))
        print(f"| {what} | {active} | {idle} | {drew} | {len(gone)} | {len(of_no_app)} | {most(waits, 8)}"
              f" | {most(stopped, 5)} | {most(crashed, 5)} |")
    print(f"\n{stood} of {len(results)} stood still. The files of the pieces that were not there:\n")
    for path, count in all_files.most_common(40):
        print(f"- {count}: {path}{' (app)' if path in apps else ''}")


if __name__ == "__main__":
    main()
