"""Tests for the framework patch that has the processes give back free heap when the screen goes
off (0039, in services.jar).

A process keeps the pages its heaps have freed until the activity manager asks it to collect its
garbage, which it did only for one that goes to the background. Whether the patch applies to the
pinned source is checked by .github/scripts/framework/check-patches.sh in the framework build;
these tests check what it changes."""

import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
VERSIONS = ("android16", "android17")


def patch(android):
    found = list((HERE / "patches/frameworks/base" / android).glob("0039-*.patch"))
    assert len(found) == 1, android
    text = found[0].read_text(encoding="utf-8").replace("\r\n", "\n")
    return text[text.index("\n---\n") + 5:]


def lines(text, marker):
    return [line[1:].strip() for line in text.splitlines()
            if line.startswith(marker) and not line.startswith(marker * 3)]


class FreeHeapPatchTests(unittest.TestCase):
    def test_nfr1_both_releases_get_the_same_change_and_nothing_is_removed(self):
        self.assertEqual(lines(patch("android16"), "+"), lines(patch("android17"), "+"))
        for android in VERSIONS:
            self.assertEqual(lines(patch(android), "-"), [], android)

    def test_nfr1_every_process_is_asked_once_as_the_screen_goes_off(self):
        for android in VERSIONS:
            added = "\n".join(lines(patch(android), "+"))
            self.assertIn("if (!isAwake && mBooted) {\nmAppProfiler.dsaLetGoOfFreeHeapLocked();", added, android)
            self.assertIn("forEachLruProcessesLOSP(false, app -> {", added, android)
            # An event asks it, and nothing asks again after a while.
            for word in ("sendMessageDelayed", "postDelayed", "sendMessageAtTime"):
                self.assertNotIn(word, added, android)

    def test_nfr1_a_frozen_process_is_left_alone(self):
        for android in VERSIONS:
            self.assertIn("if (!app.isFrozen()) {\nperformAppGcLPf(app);", "\n".join(lines(patch(android), "+")),
                          android)


if __name__ == "__main__":
    unittest.main()
