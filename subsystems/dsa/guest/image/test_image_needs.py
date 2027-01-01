#!/usr/bin/env python3
"""Tests for image_needs.py: every pinned Android build has what DSA's part of the guest needs of it."""

import io
import json
import struct
import tempfile
import unittest
import zipfile
from pathlib import Path

import image_needs
from image_needs import Need
from test_make_image import dex_file

HERE = Path(__file__).resolve().parent


class ImageNeedsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.builds = image_needs.recorded()

    def lacking(self, *need, build="16-x86_64"):
        return image_needs.missing(Need(*need), self.builds[build][1])

    def test_fr14_every_pinned_build_has_what_dsa_needs_of_it(self):
        self.assertEqual(image_needs.pinned_problems(builds=self.builds), [])

    def test_fr14_the_facts_are_those_of_the_pinned_builds(self):
        pinned = {f"{image['android_major']}-{image['arch']}": image["build_id"]
                  for image in json.loads((HERE / "inputs.json").read_text())["images"]}
        self.assertEqual({key: build_id for key, (build_id, _) in self.builds.items()}, pinned,
                         "inputs.json names another build: write android-facts.tsv again (image_needs.py record)")

    def test_fr14_a_file_system_only_android_17_mounts_is_missed_on_16(self):
        # What kept root from every app of Android 16: nobody had written down that the guard needs it.
        control = "/sys/kernel/security/dsa_su/control"
        self.assertIn(control, {need.name for need in image_needs.needs() if need.where.endswith(".rs")})
        self.assertIn("nothing mounts securityfs", self.lacking("path", control, "a.rs"))
        self.assertIsNone(self.lacking("path", control, "a.rs", build="17-x86_64"))
        mounts = ("/sys/kernel/security", "securityfs", "on post-fs && property:ro.build.version.sdk={}")
        build = self.builds["16-arm64"][1]
        for release, there in ((36, True), (37, False)):
            mounted = build._replace(mounts=build.mounts + [(*mounts[:2], mounts[2].format(release))])
            self.assertEqual(image_needs.missing(Need("path", control, "a.rs"), mounted) is None, there, release)

    def test_fr14_a_file_system_has_to_be_mounted_before_it_is_used(self):
        at = ("path", "/sys/kernel/security/x", "a.rc")
        self.assertIn("only on post-fs-data", self.lacking(*at, "on fs", build="17-x86_64"))
        self.assertIsNone(self.lacking(*at, "on boot", build="17-x86_64"))

    def test_fr14_services_programs_events_and_properties_one_release_lacks_are_missed(self):
        for kind, name in (("service", "mmd"), ("program", "/system/bin/mmd"), ("property", "ro.casefolding.adjusted")):
            self.assertIsNotNone(self.lacking(kind, name, "a.rc"), name)
            self.assertIsNone(self.lacking(kind, name, "a.rc", build="17-x86_64"), name)
        self.assertIsNone(self.lacking("event", "bpf-progs-loaded", "a.rc"))
        self.assertIsNotNone(self.lacking("event", "bpf-progs-loaded", "a.rc", build="17-x86_64"))
        self.assertIsNotNone(self.lacking("path", "/dev/somebodys-node", "a.rs"))

    def test_fr14_needs_are_read_from_scripts_and_programs_but_not_from_comments_and_tests(self):
        with tempfile.TemporaryDirectory() as folder:
            guest = Path(folder)
            (guest / "image").mkdir()
            (guest / "agent/src/test").mkdir(parents=True)
            (guest / "daemon/src").mkdir(parents=True)
            (guest / "image/dsa-a.rc").write_text(
                "# /sys/fs/one\non post-fs-data && property:ro.x=1\n    write /sys/fs/two/a 1\n    start other\n"
                "service dsa_a /vendor/bin/a\n    user root\n")
            (guest / "daemon/src/main.rs").write_text(
                '// "/proc/comment"\nconst A: &str = "/proc/used";\n#[cfg(test)]\nmod tests {\n  "/proc/tested"\n}\n')
            (guest / "agent/src/test/T.kt").write_text('"/proc/tested"')
            self.assertEqual({(need.kind, need.name) for need in image_needs.needs(guest)}, {
                ("event", "post-fs-data"), ("property", "ro.x"), ("path", "/sys/fs/two/a"), ("service", "other"),
                ("program", "/vendor/bin/a"), ("path", "/vendor/bin/a"), ("path", "/proc/used")})

    def test_fr14_an_image_is_held_against_the_scripts_it_has(self):
        files = {"SYSTEM/build.prop": b"ro.build.version.sdk=36\n", "VENDOR/etc/init/dsa-su-guard.rc": b"",
                 "SYSTEM/etc/init/hw/init.rc": b"on post-fs-data\n    mkdir /data/vendor\n"}
        found = image_needs.problems(list(files), files.__getitem__)
        self.assertTrue(any("dsa-su-guard.rc" in line and "nothing mounts securityfs" in line for line in found), found)
        self.assertFalse(any("dsa-gapps.rc" in line for line in found))

    def test_fr14_what_an_app_calls_that_the_release_lacks_is_named(self):
        def packed(*dexes):
            data = io.BytesIO()
            with zipfile.ZipFile(data, "w") as archive:
                for index, dex in enumerate(dexes, 1):
                    archive.writestr(f"classes{index if index > 1 else ''}.dex", dex)
            return data.getvalue()

        code = struct.pack("<H", 0x0E)
        there, gone, own = ("Landroid/A;", "there", "V"), ("Landroid/A;", "gone", "V"), ("Lapp/Main;", "run", "V")
        platform = packed(dex_file([there], {0: (1, code)}))
        app = packed(dex_file([own, there, gone, ("Landroid/Gone;", "x", "V")], {0: (1, code)}))
        # The platform's class has nothing above it in the dex a test makes, as java.lang.Object has not.
        self.assertEqual(image_needs.missing_calls(app, [platform]), ["Landroid/A;->gone()V", "Landroid/Gone;"])


if __name__ == "__main__":
    unittest.main()
