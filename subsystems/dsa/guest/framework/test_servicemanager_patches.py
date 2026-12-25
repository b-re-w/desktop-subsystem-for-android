"""Tests for the frameworks/native patches to servicemanager, which keeps the list of Android's
services (SYSTEM/bin/servicemanager in the image).

0038: servicemanager woke every five seconds to read how many clients each service has, for the
services that end when their last client goes. It does that now only while such a service has a
client. Whether the patch applies to the pinned source is checked by
.github/scripts/framework/check-patches.sh in the framework build; these tests check what it
changes."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
VERSIONS = ("android16", "android17")
MAIN = "cmds/servicemanager/main.cpp"
SOURCE = "cmds/servicemanager/ServiceManager.cpp"
HEADER = "cmds/servicemanager/ServiceManager.h"


def patch(android, number):
    found = list((HERE / "patches/frameworks/native" / android).glob(f"{number}-*.patch"))
    assert len(found) == 1, f"{android} {number}"
    return found[0].read_text(encoding="utf-8").replace("\r\n", "\n")


def changed(text, marker):
    """The lines the diff adds ("+") or removes ("-"), without the marker, by file."""
    files = {}
    path = None
    for line in text.splitlines():
        if line.startswith("+++ b/"):
            path = line[len("+++ b/"):]
        elif line.startswith("--- a/"):
            path = None if marker == "+" else line[len("--- a/"):]
        elif path and line.startswith(marker):
            files.setdefault(path, []).append(line[1:])
    return {name: "\n".join(lines) for name, lines in files.items()}


class SleepingServicemanagerTests(unittest.TestCase):
    def test_nfr1_only_servicemanager_changes_and_alike_on_both_releases(self):
        self.assertEqual(changed(patch("android16", "0038"), "+"), changed(patch("android17", "0038"), "+"))
        self.assertEqual(set(changed(patch("android17", "0038"), "+")), {MAIN, SOURCE, HEADER})

    def test_nfr1_the_timer_rings_once_and_is_set_again_only_for_a_service_in_use(self):
        for android in VERSIONS:
            text = patch(android, "0038")
            added = changed(text, "+")[MAIN]
            interval = text[text.index(".it_interval"):text.index(".it_value")]
            self.assertIn("+                .tv_sec = 0,", interval, android)
            self.assertIn("if (mWatching || !mManager->hasClientsToWatch()) return;", added, android)
            # After the counts are read, it is set again only if a service still has a client.
            self.assertRegex(text, r"\+        mWatching = false;\n         mManager->handleClientCallbacks\(\);\n"
                                   r"\+        watchClients\(\);", android)

    def test_nfr1_a_service_that_gets_its_first_client_is_watched_at_once(self):
        # Every way to a client goes through what servicemanager is asked, so it looks after that.
        for android in VERSIONS:
            text = patch(android, "0038")
            self.assertRegex(text, r"handlePolledCommands\(\);\n\+        if \(mHandled\) mHandled\(\);", android)
            self.assertIn("setHandled([cb] { cb->watchClients(); });", changed(text, "+")[MAIN], android)
            source = changed(text, "+")[SOURCE]
            self.assertIn("it->second.hasClients || it->second.guaranteeClient", source, android)

    def test_nfr1_a_lazy_service_hears_of_its_last_client_as_soon_as_before(self):
        for android in VERSIONS:
            # The counts are read five seconds after it is set, as before: of the timer's two
            # values only the one that made it ring again and again is gone.
            text = patch(android, "0038")
            removed = changed(text, "-")[MAIN]
            self.assertEqual(re.findall(r"tv_sec = \d+", removed), ["tv_sec = 5"], android)
            self.assertNotIn("it_value", removed, android)


if __name__ == "__main__":
    unittest.main()
