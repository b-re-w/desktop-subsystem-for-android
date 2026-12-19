"""Tests for host patch 0057: a guest sees the renderer's device without a device UUID.

Under Dozen on a Snapdragon X the renderer's instance had no ID properties, gfxstream read the
missing device UUID anyway, no guest device matched it, and ANGLE failed every display with
VK_ERROR_INITIALIZATION_FAILED. The rule is dsx_device_match.h, tested in
tests/device_match_test.cpp; these check that the renderer uses it."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
PATCH = next((HERE.parents[2] / "patches" / "gfxstream").glob("0057-*.patch"))


def read(path):
    return path.read_text(encoding="utf-8")


def added(patch):
    return "\n".join(l[1:] for l in patch.splitlines()
                     if l.startswith("+") and not l.startswith("+++"))


def removed(patch):
    return "\n".join(l[1:] for l in patch.splitlines()
                     if l.startswith("-") and not l.startswith("---"))


class PatchTests(unittest.TestCase):
    def setUp(self):
        self.patch = read(PATCH)
        self.text = added(self.patch)

    def test_pr3_the_missing_uuid_is_never_read(self):
        self.assertIn("*m_vkEmulation->getDeviceUuid();", removed(self.patch))
        self.assertIn("return !dsx::isRendererDevice(rendererDevice, candidate);", self.text)

    def test_pr3_a_vulkan_1_1_instance_asks_for_id_properties(self):
        self.assertIn("dsx::instanceHasIdProperties(", self.text)

    def test_pr3_the_patch_changes_only_the_device_lookup(self):
        files = re.findall(r"^diff --git a/(\S+) ", self.patch, flags=re.M)
        self.assertEqual(files, ["host/vulkan/VkCommonOperations.cpp",
                                 "host/vulkan/VkDecoderGlobalState.cpp"])

    def test_pr3_the_fetch_applies_0057_after_0056(self):
        self.assertIn(" 0056 0057", read(HERE.parents[2] / "dsx/hal/graphics/renderer" / "fetch.sh"))
        fetch = read(HERE.parents[2] / "dsx/hal/graphics/renderer" / "fetch.ps1")
        self.assertLess(fetch.index('"0056-*.patch"'), fetch.index('"0057-*.patch"'))


if __name__ == "__main__":
    unittest.main()
