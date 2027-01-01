"""Tests for the patches that have installd run only while it is used: frameworks/native 0080, in
servicemanager's list, and frameworks/base 0080, with which the system server holds it from a call to the
next rest. Whether they apply to the pinned source is checked by check-patches.sh in the framework build;
these tests check what they change."""

import re
import unittest

from test_servicemanager_patches import SOURCE, VERSIONS, changed, patch

INSTALLER = "services/core/java/com/android/server/pm/Installer.java"
HOLDER = "services/core/java/com/android/server/pm/DsaInstalld.java"


def body(text, start):
    """The method whose first line has `start`, up to the brace that ends it."""
    found = text[text.index(start):]
    return found[:found.index("\n    }\n")]


class InstalldTests(unittest.TestCase):
    def setUp(self):
        self.files = {android: changed(patch(android, "0080", "frameworks/base"), "+") for android in VERSIONS}

    def test_nfr1_installd_ends_at_rest_and_does_not_start_with_the_screen(self):
        for android in VERSIONS:
            added = changed(patch(android, "0080"), "+")
            self.assertEqual(set(added), {SOURCE}, android)
            self.assertIn('{"installd", "installd", nullptr, false},', added[SOURCE], android)
            self.assertNotIn(SOURCE, changed(patch(android, "0080"), "-"), android)

    def test_nfr1_both_releases_hold_it_in_the_same_way(self):
        self.assertEqual(self.files["android16"], self.files["android17"])
        self.assertEqual(set(self.files["android17"]), {INSTALLER, HOLDER})

    def test_nfr1_no_installer_keeps_installd_itself(self):
        for android in VERSIONS:
            self.assertIn("mInstalld = DsaInstalld.get();", self.files[android][INSTALLER], android)
            self.assertNotIn("IInstalld.Stub.asInterface", self.files[android][INSTALLER], android)
            removed = changed(patch(android, "0080", "frameworks/base"), "-")[INSTALLER]
            self.assertIn("mInstalld = installd;", removed, android)
            self.assertIn("binder.linkToDeath(", removed, android)

    def test_nfr1_the_system_server_lets_go_of_it_as_the_device_rests_unless_it_is_at_work(self):
        holder = self.files["android17"][HOLDER]
        self.assertIn("DsaOnCallServices.addHolder(sInstance::letGo);", holder)
        let_go = body(holder, "private boolean letGo()")
        # A call on its way, a move that goes on after its call, and a token that only this installd knows.
        self.assertIn("if (mInstalld == null || mCalls != 0 || mWorksOn) return false;", let_go)
        self.assertIn("if (mGivenOut != null && mGivenOut.get() != null) return false;", let_go)
        self.assertLess(let_go.index("return false;"), let_go.index("mInstalld = null;"))
        self.assertIn('case "moveAppDataPath", "copyAppDataPath" -> mWorksOn = true;', holder)
        # The call is counted with the lock that letGo takes, and no more once it is over, however it ends.
        self.assertRegex(body(holder, "private IInstalld begin("), r"synchronized \(mLock\)[\s\S]*mCalls\+\+;")
        self.assertRegex(body(holder, "public Object invoke("), r"finally \{\s+synchronized \(mLock\) \{\s+mCalls--;")

    def test_nfr1_a_call_waits_for_its_start_and_each_that_starts_knows_what_the_one_before_did(self):
        connect = body(self.files["android17"][HOLDER], "private void connectLocked()")
        self.assertIn("ServiceManager.waitForService(SERVICE)", connect)
        told = [connect.index(call) for call in ("installd.invalidateMounts();", "installd.setAppQuota(")]
        self.assertEqual(told, sorted(told))
        # Before anybody is given it.
        self.assertLess(told[-1], connect.index("mInstalld = installd;"))

    def test_nfr1_a_failure_of_installd_reaches_the_caller_as_it_is(self):
        invoke = body(self.files["android17"][HOLDER], "public Object invoke(")
        self.assertRegex(invoke, r"catch \(InvocationTargetException e\) \{\s+throw e\.getCause\(\);")


if __name__ == "__main__":
    unittest.main()
