"""Tests for the framework patch that has the window manager take no picture of home as the screen
goes off (0043, in services.jar).

It took one when the user had a screen lock, which DSA sets from the host's sign-in: 66 MiB on a
guest display of 4097 by 4097 pixels, kept until Android stopped. Whether the patch applies to the
pinned source is checked by .github/scripts/framework/check-patches.sh in the framework build; these
tests check what it changes."""

import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
VERSIONS = ("android16", "android17")
PICTURES = "services/core/java/com/android/server/wm/TaskSnapshotController.java"


def patch(android):
    found = list((HERE / "patches/frameworks/base" / android).glob("0043-*.patch"))
    assert len(found) == 1, android
    text = found[0].read_text(encoding="utf-8").replace("\r\n", "\n")
    return text[text.index("\n---\n") + 5:]


def lines(text, marker):
    return [line[1:].strip() for line in text.splitlines()
            if line.startswith(marker) and not line.startswith(marker * 3)]


class HomePictureTests(unittest.TestCase):
    def test_nfr1_both_releases_get_the_same_change_in_one_file(self):
        for marker in "+-":
            self.assertEqual(lines(patch("android16"), marker), lines(patch("android17"), marker))
        for android in VERSIONS:
            files = [line for line in patch(android).splitlines() if line.startswith("+++ ")]
            self.assertEqual(files, [f"+++ b/{PICTURES}"], android)

    def test_nfr1_home_is_left_out_whether_or_not_the_user_has_a_screen_lock(self):
        for android in VERSIONS:
            added = lines(patch(android), "+")
            self.assertIn("if (task.isActivityTypeHome()) {", added, android)
            removed = "\n".join(lines(patch(android), "-"))
            self.assertIn("isKeyguardSecure", removed, android)
            self.assertNotIn("isKeyguardSecure", "\n".join(added), android)

    def test_nfr1_the_tasks_of_apps_have_their_picture_as_before(self):
        for android in VERSIONS:
            for line in lines(patch(android), "-"):
                self.assertNotIn("mTmpTasks.add", line, android)
                self.assertNotIn("snapshotTasks", line, android)


if __name__ == "__main__":
    unittest.main()
