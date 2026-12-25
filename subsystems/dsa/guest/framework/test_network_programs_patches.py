"""Tests for the framework patch that lets the zygote start before the network's BPF programs.

init loads the programs beside the zygote's preload and says how far it is in a property;
system_server, once forked, waits for them before its code runs. The image starts the zygote first
only with a libandroid_runtime that names the property (make-image.py)."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE / "patches/frameworks/base"
ZYGOTE = "core/jni/com_android_internal_os_Zygote.cpp"


class NetworkProgramsPatchTests(unittest.TestCase):
    def test_nfr4_system_server_waits_for_the_networks_programs_on_an_event(self):
        for android in ("android16", "android17"):
            with self.subTest(android=android):
                found = list((BASE / android).glob("0036-*.patch"))
                self.assertEqual(len(found), 1)
                text = found[0].read_text(encoding="utf-8")
                self.assertEqual(re.findall(r"^\+\+\+ b/(\S+)$", text, re.M), [ZYGOTE])
                hunk = text[text.rindex("\n@@ "):]
                self.assertIn("nativeForkSystemServer(", hunk.splitlines()[1])
                added = "\n".join(line[1:] for line in hunk.splitlines() if line.startswith("+"))
                # In the child, after it has become system_server, and before its first Java code.
                child, parent = hunk.split("+      // DSA:", 1)
                self.assertIn("allowlisted_data_info_list", child)
                self.assertIn("} else if (pid > 0) {", parent)
                # The property's own event, with no time limit, and nothing for an image that
                # never says "loading".
                self.assertIn('if (GetProperty(kNetworkPrograms, "") == "loading") {', added)
                self.assertIn('WaitForProperty(kNetworkPrograms, "loaded");', added)
                self.assertNotIn("sleep", added)
                self.assertFalse([line for line in hunk.splitlines() if line.startswith("-")])

    def test_nfr4_the_patch_and_the_image_name_the_same_property(self):
        image = (HERE.parent / "image/make-image.py").read_text(encoding="utf-8")
        name = re.search(r'^NETWORK_PROGRAMS_PROPERTY = "([^"]+)"', image, re.M)[1]
        for android in ("android16", "android17"):
            text = next((BASE / android).glob("0036-*.patch")).read_text(encoding="utf-8")
            self.assertIn(f'constexpr char kNetworkPrograms[] = "{name}";', text)


if __name__ == "__main__":
    unittest.main()
