"""Tests for the framework patch that keeps a window's accessibility ID while it lives.

An AI agent's node ID is the window's accessibility ID with the view's, and the agent's
accessibility service is on only while a host client reads an app. 0034 (services.jar) makes
AccessibilityWindowManager give a window that registers again the ID it had, held by the
window's token and gone with it. Whether the patch applies to the pinned source, after 0033, is
checked by .github/scripts/framework/check-patches.sh in the framework build; these tests check
what it changes, in both Android versions."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE / "patches/frameworks/base"
VERSIONS = ("android16", "android17")
MANAGER = ("services/accessibility/java/com/android/server/accessibility/"
           "AccessibilityWindowManager.java")


def patch(android):
    found = list((BASE / android).glob("0034-*.patch"))
    assert len(found) == 1, android
    return found[0].read_text(encoding="utf-8").replace("\r\n", "\n")


def added(text):
    return "\n".join(line[1:] for line in text.splitlines()
                     if line.startswith("+") and not line.startswith("+++"))


class WindowIdPatches(unittest.TestCase):
    def test_fr45_a_window_keeps_its_id_while_it_lives(self):
        for android in VERSIONS:
            text = patch(android)
            self.assertEqual(re.findall(r"^\+\+\+ b/(\S+)$", text, re.M), [MANAGER], android)
            body = added(text)
            # Known by its token, which only the window manager keeps alive.
            self.assertIn("WeakHashMap<IBinder, Integer> sDsaWindowIds", body, android)
            self.assertIn("sDsaWindowIds.get(token)", body, android)
            self.assertIn("dsaKnownId != null ? dsaKnownId : sNextWindowId++", body, android)
            self.assertIn("sDsaWindowIds.put(token, windowId)", body, android)

    def test_fr45_an_id_of_an_earlier_start_names_no_window(self):
        for android in VERSIONS:
            self.assertIn("(int) (System.currentTimeMillis() / 1000) & 0x3fffffff",
                          added(patch(android)), android)

    def test_both_android_versions_get_the_same_change(self):
        first, second = (added(patch(android)) for android in VERSIONS)
        self.assertEqual(first, second)


if __name__ == "__main__":
    unittest.main()
