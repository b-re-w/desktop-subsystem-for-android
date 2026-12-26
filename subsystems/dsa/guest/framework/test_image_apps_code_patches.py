"""Tests for the framework patch that asks the ART service, after an update of the image, only about
the apps the image does not hold.

The image's own apps carry code made with it (make-image.py builds no image without it), so asking
about each of them held the start of a new image for seconds and found nothing."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE / "patches/frameworks/base"
HELPER = "services/core/java/com/android/server/pm/DexOptHelper.java"


class ImageAppsCodePatchTests(unittest.TestCase):
    def patches(self):
        for android in ("android16", "android17"):
            with self.subTest(android=android):
                found = list((BASE / android).glob("0037-*.patch"))
                self.assertEqual(len(found), 1)
                text = found[0].read_text(encoding="utf-8")
                self.assertEqual(re.findall(r"^\+\+\+ b/(\S+)$", text, re.M), [HELPER])
                lines = text[text.index("\n@@ "):].splitlines()
                # Android's own way through every app stays for every other start.
                self.assertFalse([line for line in lines if line.startswith("-")])
                yield "\n".join(line[1:] for line in lines if line.startswith("+"))

    def test_nfr4_an_update_asks_only_about_apps_the_image_does_not_hold(self):
        for added in self.patches():
            self.assertIn("reason.equals(ReasonMapping.REASON_BOOT_AFTER_OTA)", added)
            self.assertIn("if (!state.isSystem() || state.isUpdatedSystemApp()) {", added)
            self.assertIn("left.retainAll(packageNames);", added)
            self.assertRegex(added, r"if \(packageNames\.isEmpty\(\)\) \{\s+return;")
            # The choice is for this one start, not for the checks ART makes later by itself.
            self.assertRegex(added, r"finally \{\s+artManager\.clearBatchDexoptStartCallback\(\);")

    def test_nfr4_every_app_is_asked_about_when_the_images_code_may_not_fit(self):
        for added in self.patches():
            # Code for apps that are not of the build, or a boot image the image did not make.
            self.assertIn('"skip".equals(SystemProperties.get("pm.dexopt.first-boot"))', added)
            self.assertIn(".allMatch(apexInfo -> apexInfo.isFactory)", added)

    def test_nfr4_the_image_says_that_its_apps_carry_their_code(self):
        image = (HERE.parent / "image/make-image.py").read_text(encoding="utf-8")
        self.assertIn('"pm.dexopt.first-boot": "skip",', image)
        self.assertIn("first_boot_problems(", image)


if __name__ == "__main__":
    unittest.main()
