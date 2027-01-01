"""Tests for the patches that keep a sound from being late with the screen off, when what plays media has ended:
frameworks/av 0082 waits for the services as they start, frameworks/native 0082 starts all of them together, and
frameworks/base 0082 has them started as an app is about to play. Whether they apply to the pinned source is checked
by check-patches.sh in the framework build; these tests check what they change."""

import re
import unittest

import framework_lock
from test_servicemanager_patches import HEADER, ON_CALL, SOURCE, VERSIONS, changed, patch

SERVER = "services/core/java/com/android/server/"
ALARMS = "apex/jobscheduler/service/java/com/android/server/alarm/AlarmManagerService.java"
SERVICES = SERVER + "am/ActiveServices.java"
FOCUS = SERVER + "audio/MediaFocusControl.java"
SESSION = SERVER + "media/MediaSessionRecord.java"
CALL = "DsaOnCallServices.mediaMayPlay();"


class MediaStartTests(unittest.TestCase):
    def setUp(self):
        self.base = {a: changed(patch(a, "0082", "frameworks/base"), "+") for a in VERSIONS}
        self.native = {a: changed(patch(a, "0082"), "+") for a in VERSIONS}

    def test_nfr1_an_app_hears_of_a_media_service_as_it_registers_and_not_by_the_second(self):
        for android in VERSIONS:
            text = patch(android, "0082", "frameworks/av")
            added, removed = changed(text, "+"), changed(text, "-")
            self.assertEqual(len(added), 2, android)
            for name, service in (("MediaCodecList", "media.player"), ("MediaExtractorFactory", "media.extractor")):
                path = f"media/libstagefright/{name}.cpp"
                self.assertIn(f'getService(String16("{service}"))', removed[path], android)
                waits, asks = added[path].index("->waitForService("), added[path].index("->getService(")
                # Who may not be told of a service asks as before, and only after.
                self.assertLess(waits, asks, android)
        self.assertIn("SYSTEM/lib64/libstagefright.so", framework_lock.OUTPUTS)

    def test_nfr1_who_asks_for_one_that_plays_media_has_all_started(self):
        self.assertEqual(self.native["android16"], self.native["android17"])
        source = self.native["android17"][SOURCE]
        self.assertIn("if (onCall->withScreen) startWhatPlaysMedia();", source)

    def test_nfr1_the_word_that_an_app_is_about_to_play_does_not_end_the_rest(self):
        source = self.native["android17"][SOURCE]
        said = source[source.index("if (code == kDsaMediaMayPlay) {"):]
        self.assertRegex(said, r"^if \(code == kDsaMediaMayPlay\) \{\n +startWhatPlaysMedia\(\);\n +return OK;")
        number = re.search(r"kDsaMediaMayPlay = (0x[0-9a-f]+);", self.native["android17"][HEADER])[1]
        for android in VERSIONS:
            self.assertIn(f"MEDIA_MAY_PLAY = {number};", self.base[android][ON_CALL], android)

    def test_nfr1_the_system_server_says_so_once_while_the_device_rests(self):
        for android in VERSIONS:
            told = self.base[android][ON_CALL]
            self.assertIn("if (!sResting || sMediaAskedFor) return;", told, android)
            # Both ways in which they may end are followed by a new word.
            self.assertEqual(told.count("sMediaAskedFor = false;"), 2, android)
            self.assertNotIn("postDelayed", told, android)

    def test_nfr1_an_alarm_clock_a_focus_a_session_and_a_service_that_plays_have_them_started(self):
        for android in VERSIONS:
            files = self.base[android]
            self.assertEqual(set(files), {ON_CALL, ALARMS, SERVICES, FOCUS, SESSION}, android)
            self.assertIn(f"if (alarm.alarmClock != null) {CALL}", files[ALARMS], android)
            self.assertIn(CALL, files[FOCUS], android)
            # Play, three ways to play something by name, and a button with and without an answer.
            self.assertEqual(files[SESSION].count(CALL), 6, android)
            for kind in ("MEDIA_PLAYBACK", "PHONE_CALL"):
                self.assertIn(f"FOREGROUND_SERVICE_TYPE_{kind}", files[SERVICES], android)
            # The alarms are linked into services.jar, which the image takes.
            sources = framework_lock.FRAMEWORKS_BASE_SOURCES[framework_lock.SERVICES_JAR]
            self.assertTrue(any(files_of in ALARMS for files_of in sources[1:]), android)
            # Before the alarm's app is told.
            text = patch(android, "0082", "frameworks/base")
            self.assertLess(text.index("alarm.alarmClock != null"), text.index("if (alarm.wakeup) {"), android)


if __name__ == "__main__":
    unittest.main()
