"""Tests for the patches that end the media extractor and incidentd while nobody uses them: frameworks/native
0081 in servicemanager, frameworks/av 0081 in the extractor's program, which says whether anything it gave out
is held, and frameworks/base 0081, which waits for incidentd. Whether they apply to the pinned source is checked by
check-patches.sh in the framework build; these tests check what they change."""

import json
import re
import unittest

from test_servicemanager_patches import HEADER, HERE, SOURCE, VERSIONS, changed, patch

PROGRAM = "services/mediaextractor/main_extractorservice.cpp"
MANAGER = "core/java/android/os/IncidentManager.java"
COMPANION = "services/core/java/com/android/server/incident/IncidentCompanionService.java"


def function(diff, start):
    """The function whose first line the diff adds as `start`, as it is after the patch. Its last brace may be a
    line that the diff leaves as it was, so the lines around those it adds are read too."""
    after = [line[1:] for line in diff.splitlines() if line[:1] in ("+", " ")]
    first = next(at for at, line in enumerate(after) if line.startswith(start))
    return "\n".join(after[first:after.index("}", first) + 1])


class ExtractorTests(unittest.TestCase):
    def setUp(self):
        self.manager = {a: changed(patch(a, "0081"), "+") for a in VERSIONS}
        self.program = {a: changed(patch(a, "0081", "frameworks/av"), "+")[PROGRAM] for a in VERSIONS}

    def test_nfr1_both_releases_get_the_same_change(self):
        self.assertEqual(self.manager["android16"], self.manager["android17"])
        self.assertEqual(self.program["android16"], self.program["android17"])

    def test_nfr1_the_extractor_ends_only_once_it_says_that_nobody_holds_anything_of_it(self):
        source = self.manager["android17"][SOURCE]
        self.assertIn('{"media.extractor", "mediaextractor", nullptr, true, OnCallService::SAYS_SO, true},', source)
        # At rest it is asked and left running: what ends the others comes after the `continue`.
        asked = source[source.index("if (onCall.unused == OnCallService::SAYS_SO) {"):]
        self.assertLess(asked.index("continue;"), asked.index("ended.push_back"))
        self.assertIn("transact(kDsaMayEnd, ask, nullptr, IBinder::FLAG_ONEWAY)", asked)

    def test_nfr1_an_answer_counts_only_from_the_process_itself_and_if_nobody_was_given_it_since(self):
        source = self.manager["android17"][SOURCE]
        ends = function(patch("android17", "0081"), "void ServiceManager::endOneThatIsNotUsed(pid_t pid, int32_t question)")
        self.assertIn("if (!mDeviceRests) return;", ends)
        self.assertIn("it->second.ctx.debugPid != pid", ends)
        self.assertIn("question <= 0 || service.question != question", ends)
        # Nobody is given it from before init is told to end it.
        self.assertLess(ends.index("service.ending->store(true);"), ends.index('"ctl.stop"'))
        # Both ways in which somebody is given a service that runs take the question back.
        self.assertIn("        service->question = 0;", source)
        self.assertIn("        it->second.question = 0;", source)

    def test_nfr1_the_extractor_says_so_only_when_the_driver_knows_of_no_other_object(self):
        program = self.program["android17"]
        self.assertIn("if (holdsForOthers()) return OK;", program)
        self.assertLess(program.index("if (holdsForOthers()) return OK;"), program.index("transact(kDsaNobodyHolds"))
        # What cannot be read is taken as held.
        self.assertIn("if (words < 0) return true;", program)
        self.assertIn("if (now < 0 || static_cast<size_t>(now) > objects.size()) return true;", program)
        # With the number it was asked with, so that a late answer is not taken for one to the next question.
        self.assertIn("says.writeInt32(data.readInt32());", program)
        self.assertIn("getCallingUid() != AID_SYSTEM", program)
        self.assertIn("sp<DsaMediaExtractorService>::make()", program)

    def test_nfr1_both_sides_name_the_question_and_the_answer_by_the_same_numbers(self):
        for name in ("kDsaMayEnd", "kDsaNobodyHolds"):
            numbers = [re.search(rf"constexpr uint32_t {name} = (0x[0-9a-f]+);", text)[1]
                       for text in (self.manager["android17"][HEADER], self.program["android17"])]
            self.assertEqual(*numbers)
        rest = changed(patch("android17", "0039"), "+")[HEADER] + changed(patch("android17", "0040"), "+")[HEADER]
        for number in re.findall(r"= (0x0044534[0-9]);", rest):
            self.assertNotIn(number, self.program["android17"])

    def test_nfr1_a_check_for_mediaserver_or_the_extractor_starts_it(self):
        source = self.manager["android17"][SOURCE]
        self.assertIn('{"media.player", "media", nullptr, true, OnCallService::NOT_HELD, true},', source)
        self.assertIn("tryGetService(name, onCall != nullptr && onCall->startsOnCheck);", source)

    def test_nfr1_the_framework_builds_the_extractors_program_and_what_it_is_linked_with(self):
        import framework_lock
        self.assertEqual(framework_lock.OUTPUTS["SYSTEM/bin/mediaextractor"], "system/bin/mediaextractor")
        # Its library is the published one.
        self.assertNotIn("SYSTEM/lib64/libmediaextractorservice.so", framework_lock.OUTPUTS)
        for version in json.loads((HERE / "framework-lock.json").read_text())["versions"]:
            projects = {p["path"]: p for p in version["projects"]}
            self.assertIn("external/minijail", projects, version["android"])
            for folder in ("services/mediaextractor", "media/module/minijail"):
                self.assertIn(folder, projects["frameworks/av"]["cone"], version["android"])


class IncidentdTests(unittest.TestCase):
    def test_nfr5_incidentd_is_never_ended_once_anybody_was_given_it(self):
        for android in VERSIONS:
            source = changed(patch(android, "0081"), "+")[SOURCE]
            self.assertIn('{"incident", "incidentd", nullptr, false, OnCallService::NEVER_GIVEN, true},', source)
            self.assertIn("if (onCall.unused == OnCallService::NEVER_GIVEN && it->second.everGiven) continue;", source)
            # Who asks, who waited for it to register, and who waits for it while it runs.
            for given in ("service->everGiven = true;", "mNameToService[name].everGiven = true;",
                          "it->second.everGiven = true;"):
                self.assertIn(given, source, android)
            self.assertNotIn("everGiven = false", source, android)

    def test_nfr5_a_report_waits_for_incidentd_instead_of_being_dropped(self):
        for android in VERSIONS:
            files = changed(patch(android, "0081", "frameworks/base"), "+")
            self.assertEqual(set(files), {MANAGER, COMPANION}, android)
            for text in files.values():
                self.assertIn("ServiceManager.waitForService(Context.INCIDENT_SERVICE)", text, android)


if __name__ == "__main__":
    unittest.main()
