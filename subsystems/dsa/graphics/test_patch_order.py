"""Each graphics patch is made over the ones before it.

fetch.sh finds a patch that is not, but only a graphics build fetches the upstream sources. What a
patch leaves in a file is known without them: the lines it adds and those around them. A later patch
of the same place has to expect these lines, so this follows them from patch to patch, in the order
the build applies them. A place no earlier patch has shown is not checked here.
"""

import re
import unittest
from pathlib import Path

PATCHES = Path(__file__).resolve().parents[3] / "patches"
MESA, GFXSTREAM = PATCHES / "mesa", PATCHES / "gfxstream"
HUNK = re.compile(r"@@ -(\d+)(?:,\d+)? \+\d+(?:,\d+)? @@")
# A hunk with this many lines in a row that are known is of that place, or of one that has them all.
ANCHOR = 4
# It may be this far from the line its header names: git finds a place that moved as well. One that
# has some of the lines and not the others has to be nearer: files have functions that are alike.
FAR = 200
NEAR = 40


def hunks(text):
    """The hunks of a patch by file: where each begins in the file before it, and its lines."""
    files, name, lines = {}, None, None
    for line in text.splitlines():
        if line.startswith("diff --git "):
            name, lines = line.split(" b/", 1)[1], None
            files[name] = []
        elif found := HUNK.match(line):
            lines = []
            files[name].append((int(found[1]), lines))
        elif lines is not None and line[:1] in (" ", "+", "-", ""):
            lines.append((line[:1] or " ", line[1:]))
    return files


def longest_run(before, known, at):
    """The most lines in a row, blank ones aside, that `known` has as `before` does from `at` on."""
    longest = run = 0
    for number, line in enumerate(before, at):
        run = run + bool(line.strip()) if known.get(number) == line else 0
        longest = max(longest, run)
    return longest


def place(before, known, start):
    """Where the lines `before` are, and the first of them that is another there, if one is."""
    best, at, wrong, wrong_at = 1, start, None, start
    for moved in sorted(range(-FAR, FAR + 1), key=abs):
        run = longest_run(before, known, start + moved)
        if run <= 1:
            continue
        other = [(line, known[number]) for number, line in enumerate(before, start + moved)
                 if known.get(number, line) != line]
        if not other and run > best:
            best, at = run, start + moved
        elif other and run >= ANCHOR and abs(moved) <= NEAR and not wrong:
            wrong, wrong_at = other[0], start + moved
    return (at, None) if best >= ANCHOR or not wrong else (wrong_at, wrong)


def problems(patches):
    """What each of `patches`, (name, text) in the order they are applied, expects and is not so."""
    files, found = {}, []
    for patch, text in patches:
        for name, changes in hunks(text).items():
            known = files.get(name, {})
            # From the last to the first, so that each is where its header says.
            for start, lines in reversed(changes):
                before = [line for sign, line in lines if sign != "+"]
                after = [line for sign, line in lines if sign != "-"]
                at, wrong = place(before, known, start)
                if wrong:
                    found.append(f"{patch}: {name}:{at} is to have {wrong[0]!r}, and an earlier "
                                 f"patch leaves {wrong[1]!r} there")
                end, grown = at + len(before), len(after) - len(before)
                known = {number + (grown if number >= end else 0): line
                         for number, line in known.items() if not at <= number < end}
                known.update(enumerate(after, at))
            files[name] = known
    return found


def read(paths):
    return [(path.name, path.read_text(encoding="utf-8")) for path in paths]


class PatchOrder(unittest.TestCase):
    def test_pr3_each_mesa_patch_is_made_over_the_ones_before_it(self):
        first = [next(MESA.glob(f"{number}-*.patch")) for number in ("0002", "0003", "0008")]
        self.assertEqual(problems(read(first + sorted((MESA / "guest").glob("*.patch")))), [])

    def test_pr3_each_gfxstream_patch_of_the_guest_is_made_over_the_ones_before_it(self):
        first = [next(GFXSTREAM.glob("0001-*.patch"))]
        self.assertEqual(problems(read(first + sorted((GFXSTREAM / "guest").glob("*.patch")))), [])

    def test_pr3_each_gfxstream_patch_of_the_host_is_made_over_the_ones_before_it(self):
        self.assertEqual(problems(read(sorted(GFXSTREAM.glob("*.patch")))), [])

    def test_pr3_a_patch_made_without_an_earlier_one_is_found(self):
        def patch(*lines, at=10):
            return "\n".join(["diff --git a/f.c b/f.c", "--- a/f.c", "+++ b/f.c", f"@@ -{at},9 +{at},9 @@", *lines])

        logs = patch(" one", " two", " three", " if (!it) {", "+    log();", "     return;", " }")
        alone = [" one", " two", " three", "-if (!it) {", "+if (!it || old(it)) {", "     return;", " }"]
        over = [" three", " if (!it) {", "     log();", "     return;", " }", "+look(it);"]
        self.assertEqual(len(problems([("1", logs), ("2", patch(*alone))])), 1)
        self.assertEqual(problems([("1", logs), ("2", patch(*over, at=12))]), [])
        # A place that moved meanwhile is still that place, and one elsewhere is not known.
        self.assertEqual(len(problems([("1", logs), ("2", patch(*alone, at=30))])), 1)
        self.assertEqual(problems([("1", logs), ("2", patch(*alone, at=900))]), [])


if __name__ == "__main__":
    unittest.main()
