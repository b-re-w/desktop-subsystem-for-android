"""Tests for the SurfaceFlinger patch that tells the composer which layers are secure
(Android 16 0010, Android 17 0011).

The hwcomposer posts a frame with a secure layer to another display than one without
(dsx/hal/graphics/include/dsx_display_id.h), and the local API's picture of such a frame is
black.
Whether the patch applies to the pinned source, in order, is checked by
.github/scripts/framework/check-patches.sh in the framework build; these tests check what it
changes."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
NATIVE = HERE / "patches/frameworks/native"
COMMITS = {"android16": "fcbde2bcff56ca1d7bec9cabf8bdca5e288bf103",
           "android17": "ae266dcb706d083868578cfedce381ef44488a07"}
# For each Android: this patch, and the one before it.
NUMBERS = {"android16": ("0010", "0009"), "android17": ("0011", "0010")}
HWCOMPOSER = HERE.parent / "hwcomposer/src"


def read(path):
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def patch(android):
    found = list((NATIVE / android).glob(f"{NUMBERS[android][0]}-*.patch"))
    assert len(found) == 1, android
    return read(found[0])


def diff(android):
    text = patch(android)
    return text[text.index("diff --git"):]


class SecureLayerTests(unittest.TestCase):
    def test_fr45_every_layer_says_whether_it_is_secure(self):
        for android in COMMITS:
            text = diff(android)
            self.assertIn("+    if (auto error = hwcLayer->setSecure(outputIndependentState->isSecure ||", text, android)
            # A buffer of layers flattened together may hold a secure one.
            self.assertIn("+                                         state.overrideInfo.buffer != nullptr);", text, android)
            self.assertIn("+    std::optional<bool> mSecure;", text, android)

    def test_fr45_surfaceflinger_and_the_hwcomposer_mean_the_same_key(self):
        key = re.search(r"kSecureLayerKey = (0x[0-9a-f]+);", read(HWCOMPOSER / "display.h")).group(1)
        for android in COMMITS:
            self.assertIn(f"static_cast<Hwc2::PerFrameMetadataKey>({key})", diff(android), android)

    def test_fr45_the_hwcomposer_lists_no_hdr_key_that_would_share_the_field(self):
        source = read(HWCOMPOSER / "composer_client.cpp")
        answer = source[source.index("ComposerClient::getPerFrameMetadataKeys("):]
        self.assertNotIn("push_back", answer[:answer.index("\n}\n")])

    def test_fr45_a_layer_nobody_spoke_for_counts_as_secure(self):
        self.assertIn("bool notSecure = false;", read(HWCOMPOSER / "display.h"))
        self.assertIn("layer.notSecure = entry->value == 0.0f;", read(HWCOMPOSER / "display.cpp"))

    def test_fr45_the_patch_takes_nothing_out_and_names_its_commit(self):
        for android, commit in COMMITS.items():
            number, before = NUMBERS[android]
            removed = [l for l in diff(android).splitlines() if l.startswith("-") and not l.startswith("--- ")]
            self.assertEqual(removed, [], android)
            self.assertIn(f"Applies to frameworks/native at {commit}", patch(android), android)
            self.assertIn(f"after {before}.", patch(android), android)


if __name__ == "__main__":
    unittest.main()
