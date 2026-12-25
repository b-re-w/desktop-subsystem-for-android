"""Tests for the framework patch that tells the kernel which app each process is of as it is forked
(0035, in framework.jar and libandroid_runtime.so).

Whether the patch applies to the pinned source, in order, is checked by
.github/scripts/framework/check-patches.sh in the framework build; these tests check what it
changes."""

import re
import unittest
from pathlib import Path

from test_webview_zygote_patches import COMMITS, HERE, VERSIONS, added, hunks, lines, method

BASE = HERE / "patches/frameworks/base"
KERNEL = HERE.parents[3] / "dsx/kernel/linux/arch/hosted/kernel/program.c"
NATIVE = "core/jni/com_android_internal_os_Zygote.cpp"
LOOP = "core/jni/com_android_internal_os_ZygoteCommandBuffer.cpp"
CONNECTION = "core/java/com/android/internal/os/ZygoteConnection.java"
PROCESS = "core/java/android/os/ZygoteProcess.java"


def patch(android):
    found = list((BASE / android).glob("0035-*.patch"))
    assert len(found) == 1, android
    return found[0].read_text(encoding="utf-8").replace("\r\n", "\n")


class ProcessAppPatchTests(unittest.TestCase):
    def test_each_android_has_the_patch_for_its_own_source(self):
        for android in VERSIONS:
            with self.subTest(android):
                text = patch(android)
                self.assertIn(COMMITS[android], text)
                self.assertTrue(list(hunks(text)))
                for _, old, new, body in hunks(text):
                    self.assertEqual(old, sum(not line.startswith("+") for line in body))
                    self.assertEqual(new, sum(not line.startswith("-") for line in body))

    def test_fr37_every_fork_says_what_the_child_is_of(self):
        for android in VERSIONS:
            with self.subTest(android):
                text = patch(android)
                native = added(text, NATIVE)
                say = method(native, "static int DsaSayNextChild()")
                # Nothing said is said too, so no child is taken for the one before.
                self.assertIn('std::string_view("none")', say)
                self.assertIn("close(fd);", say)
                # Written between the check of the open files and the fork.
                body = "\n".join(line[1:] for hunk in hunks(text) for line in hunk[3])
                self.assertRegex(body, r"dsa_error = DsaSayNextChild\(\);\n\n  pid_t pid = fork\(\);")
                self.assertRegex(added(text, LOOP), r"zygote::DsaNameNextChild\([^;]*names_children=\*/ false\);")
                self.assertIn("Zygote.nativeDsaNameNextChild(parsedArgs.mPackageName,", added(text, CONNECTION))

    def test_fr37_a_process_shows_itself_under_no_name_but_its_own(self):
        for android in VERSIONS:
            with self.subTest(android):
                text = patch(android)
                native = added(text, NATIVE)
                # An app's code runs in what the zygote forks, which may say nothing. The WebView
                # zygote alone may, and is known by its user, not by what the command calls it.
                self.assertIn('gDsaNamesChildren = gDsaNextChild == "names";', native)
                self.assertRegex(added(text, CONNECTION),
                                 r"mStartChildZygote\s+&& parsedArgs\.mUid == Process\.WEBVIEW_ZYGOTE_UID")
                # The package is the activity manager's word, never the process's name.
                self.assertNotIn("mNiceName", added(text, CONNECTION))
                self.assertIn('"--package-name="', added(text, LOOP))

    def test_nfr5_a_framework_without_the_method_still_starts(self):
        # The image may carry the published framework.jar beside the patched library. A method of
        # the table that the class does not declare aborts the zygote.
        for android in VERSIONS:
            with self.subTest(android):
                text = patch(android)
                native = added(text, NATIVE)
                declared = re.search(r"static native void (\w+)\(String \w+, boolean \w+\);",
                                     added(text, "core/java/com/android/internal/os/Zygote.java"))
                self.assertIsNotNone(declared)
                self.assertEqual(1, native.count(f'"{declared.group(1)}"'))
                self.assertRegex(native, r'kDsaMethod = \{\s+"' + declared.group(1)
                                 + r'", "\(Ljava/lang/String;Z\)V",')
                self.assertRegex(native, r"if \(env->RegisterNatives\(gZygoteClass, &kDsaMethod, 1\) "
                                 r"!= JNI_OK\) \{\s+env->ExceptionClear\(\);")

    def test_fr37_an_apps_zygote_is_the_apps(self):
        self.assertIn("mAppInfo.packageName", added(patch("android16"), "core/java/android/os/AppZygote.java"))
        self.assertIn("unused.packageName", added(patch("android17"), PROCESS))
        for android in VERSIONS:
            removed = "\n".join(lines(patch(android), "-", PROCESS))
            self.assertIn("null /* packageName */", removed)

    def test_the_kernel_reads_what_the_zygote_writes(self):
        kernel = KERNEL.read_text(encoding="utf-8")
        for android in VERSIONS:
            with self.subTest(android):
                native = added(patch(android), NATIVE)
                path = re.search(r'kDsaNextChild\[\] = "([^"]+)"', native).group(1)
                folder, name = path.removeprefix("/sys/kernel/security/").split("/")
                self.assertIn(f'securityfs_create_dir("{folder}"', kernel)
                self.assertIn(f'securityfs_create_file("{name}"', kernel)
                for word in ('"name "', '"names"', '"none"'):
                    self.assertIn(word, native)
                    self.assertIn(word, kernel)


if __name__ == "__main__":
    unittest.main()
