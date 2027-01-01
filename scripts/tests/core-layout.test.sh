#!/usr/bin/env bash
# dsx/ has the folders that were agreed on and no other and depends on nothing outside, its README tells of each, and no subsystem keeps a
# copy of a file that all of them share. Both repositories have this same test. The copies that are left in
# a repository are in core-layout.copies.txt beside it, which may only get shorter.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
python3 - <<'PY'
import posixpath
import re
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path, PurePosixPath

# A new folder needs the owner's permission (dsx/README.md says where else something goes). The folders of each
# one are listed as well, so that a change that adds one shows it here.
FOLDERS = {
    "kernel": "examples linux tests xnu",
    "process": "apps bin contain examples shell tests",
    "syscall": "examples tests tools",
    "memory": "examples tests",
    "files": "disk_image examples image tests",
    "hal": "audio bluetooth camera cellular examples gamepads geodata graphics include names proxy "
           "render_gpu sensors tests",
    "window": "app_window compositor examples input notice ui_text widget_windows wm",
    "base": "exe-resources ui_text",
    "protocol": "admin codegen cpp generated guest_windows java schema tests transport vectors",
    "api": "tests tools update web",
}
FILES = {"Cargo.toml", "Cargo.lock", "README.md"}
# What the subsystems share, whose files none of them may have a copy of.
SHARED = ("dsx/", "apps/setup/", "apps/settings/common/")
# Of the lines of two files of one name, how many have to be the same for one to be a copy of the other, and
# how many lines a file has to have: short ones of one kind are alike by nature.
ALIKE, SHORTEST = 0.7, 10
# A copy may have another name, or be one part of a longer file. So every source file of a subsystem is also
# looked at in runs of this many lines, and is a copy when this share of its runs is in one shared file. The
# copies there were had 0.44 and more, and files that are merely of one kind 0.33 at most. Lines of a few
# characters (braces) make no run, and a file with fewer runs says too little.
RUN, RUNS_ALIKE, FEWEST_RUNS, TELLING = 5, 0.4, 20, 4
SOURCES = {".rs", ".cs", ".kt", ".java", ".swift", ".c", ".h", ".cpp", ".cc", ".xaml", ".sh", ".ps1", ".py",
           ".targets", ".props", ".cmake"}
# Every package has to have these itself, and they are alike by nature.
OWN = {"Cargo.toml", "Cargo.lock", "build.rs"}

failed = []
told = subprocess.run(["git", "ls-files", "-z"], check=True, stdout=subprocess.PIPE).stdout
paths = [path for path in told.decode().split("\0") if path and Path(path).is_file()]
core = [PurePosixPath(path).parts[1:] for path in paths if path.startswith("dsx/")]

top = {parts[0] for parts in core if len(parts) > 1}
for name in sorted(top - FOLDERS.keys()):
    failed.append(f"dsx/{name}/ is not one of the core's folders; dsx/README.md says where it goes")
for name in sorted(FOLDERS.keys() - top):
    failed.append(f"dsx/{name}/ is gone, and the list of this test still has it")
for name in sorted({parts[0] for parts in core if len(parts) == 1} ^ FILES):
    failed.append(f"dsx/ has to have {', '.join(sorted(FILES))} beside its folders and nothing else: {name}")
for name, known in FOLDERS.items():
    inside = {parts[1] for parts in core if parts[0] == name and len(parts) > 2}
    for other in sorted(inside ^ set(known.split())):
        failed.append(f"dsx/{name}/{other}/ is new or gone: change the list of this test, if it belongs there")

# The core stands on nothing of this repository but itself.
for manifest in (path for path in paths if path.startswith("dsx/") and path.endswith("/Cargo.toml")):
    for place in re.findall(r'^[^#\n]*?\bpath\s*=\s*"([^"]+)"', Path(manifest).read_text(encoding="utf-8"), re.M):
        there = posixpath.normpath(posixpath.join(posixpath.dirname(manifest), place))
        if not there.startswith("dsx/") or place.startswith("/"):
            failed.append(f"{manifest} needs {there}, which is outside dsx/: what the core needs is in the core")

readme = Path("dsx/README.md").read_text(encoding="utf-8")
table = re.search(r"^\| Folder \|.*?\n\n", readme, re.M | re.S)
described = re.findall(r"^\| `([^`]+)` \|", table[0] if table else "", re.M)
if sorted(described) != sorted(FOLDERS):
    failed.append(f"the table of dsx/README.md has other folders: {' '.join(described)}")


def lines(path):
    try:
        text = Path(path).read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return None
    return Counter(line.strip() for line in text.splitlines() if line.strip())


shared = defaultdict(list)
for path in paths:
    if path.startswith(SHARED):
        shared[PurePosixPath(path).name].append(path)
copies = {}
for path in paths:
    name = PurePosixPath(path).name
    if not path.startswith("subsystems/") or name in OWN or name not in shared:
        continue
    own = lines(path)
    if own is None or own.total() < SHORTEST:
        continue
    for other in shared[name]:
        its = lines(other)
        if its and 2 * (own & its).total() / (own.total() + its.total()) >= ALIKE:
            copies[path] = other


def runs(path):
    told = [line.strip() for line in Path(path).read_text(encoding="utf-8", errors="replace").splitlines()]
    told = [line for line in told if len(line) >= TELLING]
    return Counter(tuple(told[at:at + RUN]) for at in range(len(told) - RUN + 1))


def is_source(path):
    # What a generator wrote is alike wherever it wrote it.
    return PurePosixPath(path).suffix in SOURCES and "/generated/" not in path


shares = defaultdict(set)
for path in paths:
    if path.startswith(SHARED) and is_source(path):
        for run in runs(path):
            shares[run].add(path)
for path in paths:
    if not path.startswith("subsystems/") or not is_source(path) or path in copies:
        continue
    own = runs(path)
    found = Counter()
    for run, times in own.items():
        for other in shares.get(run, ()):
            found[other] += times
    if own.total() >= FEWEST_RUNS and found:
        other, times = found.most_common(1)[0]
        if times >= RUNS_ALIKE * own.total():
            copies[path] = other

left = Path("scripts/tests/core-layout.copies.txt")
allowed = [line.strip() for line in left.read_text(encoding="utf-8").splitlines()] if left.is_file() else []
allowed = {line for line in allowed if line and not line.startswith("#")}
for path in sorted(copies.keys() - allowed):
    failed.append(f"{path} is a copy of {copies[path]}: use that one, and pass in what is this subsystem's own")
for path in sorted(allowed - copies.keys()):
    failed.append(f"{path} is no copy any more: take its line out of {left}")

for why in failed:
    print(f"fail: {why}", file=sys.stderr)
sys.exit(bool(failed))
PY
echo "ok    dsx/ has its own folders alone and needs nothing outside, and no subsystem has a copy of a shared file"
