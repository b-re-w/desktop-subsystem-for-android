"""Tests for the SurfaceFlinger patch that stops the display's ticks while nothing is drawn
(Android 16 0010, Android 17 0011).

SurfaceFlinger left the ticks of a display without reliable present fences on for ever, which
woke the composer and SurfaceFlinger 60 or more times a second while no window changed. Whether
the patch applies to the pinned source, in order, is checked by
.github/scripts/framework/check-patches.sh in the framework build; these tests check what it
changes. How the frames come out is tested in hwcomposer/tests/vsync_still_test.cpp, which has the
same rules on a clock of its own."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
NATIVE = HERE / "patches/frameworks/native"
COMMITS = {"android16": "fcbde2bcff56ca1d7bec9cabf8bdca5e288bf103",
           "android17": "ae266dcb706d083868578cfedce381ef44488a07"}
# For each Android: this patch, and the one before it.
NUMBERS = {"android16": ("0010", "0009"), "android17": ("0011", "0010")}
SCHEDULER = "services/surfaceflinger/Scheduler/"
PACING_TEST = HERE.parent / "hwcomposer/tests/vsync_still_test.cpp"
COMPOSER = HERE.parent / "hwcomposer/src/composer.cpp"


def patch(android):
    found = list((NATIVE / android).glob(f"{NUMBERS[android][0]}-*.patch"))
    assert len(found) == 1, android
    return found[0].read_text(encoding="utf-8").replace("\r\n", "\n")


def files(text):
    """What the patch does to each file: its hunks' lines."""
    found = {}
    for part in text.split("diff --git ")[1:]:
        name = part.split(" b/", 1)[1].split("\n", 1)[0]
        found[name] = part[part.index("@@"):]
    return found


class StillVsyncTests(unittest.TestCase):
    def test_nfr3_the_ticks_stop_after_the_last_frame(self):
        for android in COMMITS:
            reactor = files(patch(android))[SCHEDULER + "VSyncReactor.cpp"]
            self.assertIn("-      mMoreSamplesNeeded = true;\n", reactor, android)
            self.assertIn("+      mMoreSamplesNeeded |= timestamp - mLastUse < kHwVsyncAfterUse;\n", reactor, android)

    def test_fr60_every_frame_and_every_request_for_ticks_counts(self):
        # A present counts whatever its fence says, so it is noted before the fence is looked at.
        for android in COMMITS:
            reactor = files(patch(android))[SCHEDULER + "VSyncReactor.cpp"]
            self.assertEqual(reactor.count("+    mLastUse = mClock->now();\n"), 2, android)
            self.assertLess(reactor.index("+    mLastUse = mClock->now();\n"),
                            reactor.index("fence->getCachedSignalTime()"), android)

    def test_fr60_the_ticks_grid_is_kept_while_they_are_off(self):
        for android in COMMITS:
            predictor = files(patch(android))[SCHEDULER + "VSyncPredictor.cpp"]
            kept = predictor.index("+        mKnownTimestamp = std::max(mKnownTimestamp.value_or(lastTick), lastTick);")
            # Before the samples and the slope it is worked out from are let go of.
            self.assertLess(kept, predictor.index(" mRateMap[idealPeriod()] = {idealPeriod(), 0};"), android)

    def test_fr60_the_pacing_test_has_the_patchs_rules(self):
        wait = r"kHwVsyncAfterUse = ([\d']+);"
        pacing = PACING_TEST.read_text(encoding="utf-8")
        for android in COMMITS:
            header = files(patch(android))[SCHEDULER + "VSyncReactor.h"]
            self.assertEqual(re.search(wait, header).group(1), "750'000'000", android)
        self.assertIn("kStillAfter = 750 * kMs;", pacing)

    def test_nfr3_the_composer_is_a_display_the_patch_speaks_of(self):
        self.assertIn("PRESENT_FENCE_IS_NOT_RELIABLE", COMPOSER.read_text(encoding="utf-8"))

    def test_nfr3_every_hunk_counts_its_lines(self):
        for android in COMMITS:
            for name, text in files(patch(android)).items():
                for hunk in re.split(r"(?m)^(?=@@ )", text)[1:]:
                    head, *body = hunk.rstrip("\n").split("\n")
                    old, new = re.match(r"@@ -\d+,(\d+) \+\d+,(\d+) @@", head).groups()
                    self.assertEqual(int(old), sum(1 for l in body if l[:1] in " -"), (android, name, head))
                    self.assertEqual(int(new), sum(1 for l in body if l[:1] in " +"), (android, name, head))

    def test_nfr3_the_patch_comes_after_the_last_one_and_names_its_commit(self):
        for android, commit in COMMITS.items():
            number, before = NUMBERS[android]
            names = sorted(p.name[:4] for p in (NATIVE / android).glob("*.patch"))
            self.assertEqual(names, sorted(set(names)), android)
            self.assertEqual(names.index(number), names.index(before) + 1, android)
            self.assertIn(f"Applies to frameworks/native at {commit}", patch(android), android)
            self.assertIn(f"after {before}.", patch(android), android)

    def test_nfr3_no_em_dash(self):
        for android in COMMITS:
            self.assertNotIn(chr(0x2014), patch(android), android)


if __name__ == "__main__":
    unittest.main()
