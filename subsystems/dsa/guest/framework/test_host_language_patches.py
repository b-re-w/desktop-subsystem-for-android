"""Tests for the framework patch that starts Android in the languages of the host's user (0034, in
services.jar).

The host gives its user's languages with the boot (ro.boot.dsa.locales), written as the agent
would set them once it connects. The activity task manager makes them the system's before the
first configuration is made from the settings, so no app starts in another language. Whether the
patch applies to the pinned source is checked by .github/scripts/framework/check-patches.sh in the
framework build; these tests check what it changes, for every Android release DSA ships."""

import json
import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
BASE = HERE / "patches/frameworks/base"
COMMITS = {"android16": "45034f0663f960d9ee5fb0a101a4732b71f6e2f4",
           "android17": "94b4c163b7dfe5ce3607f7bb8456f9573f7de57d"}
SERVICE = "services/core/java/com/android/server/wm/ActivityTaskManagerService.java"
KEY = "ro.boot.dsa.locales"


def versions():
    """Every Android release DSA ships an image of, as subsystems/dsa/android-versions.json lists them."""
    majors = json.loads((REPO / "subsystems/dsa/android-versions.json").read_text(encoding="utf-8"))["supported_majors"]
    return [f"android{major}" for major in majors]


def patch(android, number="0034"):
    found = list((BASE / android).glob(f"{number}-*.patch"))
    assert len(found) == 1, (android, number)
    return found[0].read_text(encoding="utf-8").replace("\r\n", "\n")


def lines(text, marker, path=None):
    """The lines of `path` (or every file) that start with `marker` ("+" added, "-" removed). What
    git writes before the first file, its "---" line too, is no line of the change."""
    found = []
    current = None
    for line in text.splitlines():
        if line.startswith("+++ b/"):
            current = line[len("+++ b/"):]
        elif line.startswith("--- a/"):
            continue
        elif current is not None and line.startswith(marker) and path in (None, current):
            found.append(line[1:])
    return found


def added(text, path=None):
    return "\n".join(lines(text, "+", path))


def method(joined, signature):
    """The body of the method that starts with `signature` among the added lines."""
    start = joined.index(signature)
    depth = 0
    for i in range(start, len(joined)):
        if joined[i] == "{":
            depth += 1
        elif joined[i] == "}":
            depth -= 1
            if depth == 0:
                return joined[start:i + 1]
    raise AssertionError(f"{signature} does not end")


class HostLanguagePatchTests(unittest.TestCase):
    def test_fr30_every_supported_android_has_the_patch(self):
        for android in versions():
            self.assertIn(android, COMMITS, f"{android} needs the patch and its pinned commit")
            headers = [l for l in patch(android).splitlines() if l.startswith(("--- ", "+++ "))]
            self.assertEqual(headers, [f"--- a/{SERVICE}", f"+++ b/{SERVICE}"], android)
            self.assertEqual(lines(patch(android), "-"), [], f"{android}: only lines are added")

    def test_fr30_the_languages_are_there_before_the_first_configuration_is_read(self):
        for android in versions():
            self.assertIn("+        dsaTakeHostLanguages(resolver);\n"
                          "         final Configuration configuration = new Configuration();\n"
                          "         Settings.System.getConfiguration(resolver, configuration);\n",
                          patch(android), android)

    def test_fr30_nothing_changes_when_the_host_gives_no_languages(self):
        # A host that gives none leaves the property unset, which reads as an empty list, and the
        # method returns before it reads or writes anything else.
        for android in versions():
            take = method(added(patch(android)), "private void dsaTakeHostLanguages(ContentResolver resolver) {")
            self.assertTrue(take.startswith(
                "private void dsaTakeHostLanguages(ContentResolver resolver) {\n"
                f'        final LocaleList locales = dsaLanguagesOf(SystemProperties.get("{KEY}", ""));\n'
                "        if (locales.isEmpty()) {\n"
                "            return;\n"
                "        }\n"), (android, take))

    def test_fr30_only_well_formed_language_tags_are_taken(self):
        for android in versions():
            parse = method(added(patch(android)), "private static LocaleList dsaLanguagesOf(String tags) {")
            # Locale.Builder refuses a malformed tag, which Locale.forLanguageTag would cut short.
            self.assertIn("new java.util.Locale.Builder().setLanguageTag(tag.trim()).build();", parse, android)
            self.assertIn("} catch (java.util.IllformedLocaleException e) {", parse, android)
            self.assertIn("if (!locale.getLanguage().isEmpty() && !locales.contains(locale)) {", parse, android)
            self.assertNotIn("forLanguageTag", parse, android)

    def test_fr30_the_settings_are_written_only_when_they_differ(self):
        for android in versions():
            take = method(added(patch(android)), "private void dsaTakeHostLanguages(ContentResolver resolver) {")
            read = take.index("if (!tags.equals(Settings.System.getStringForUser(")
            write = take.index("Settings.System.putStringForUser(")
            self.assertLess(read, write, android)
            self.assertIn('if (!language.equals(SystemProperties.get("persist.sys.locale"))) {', take, android)

    def test_fr30_both_versions_make_the_same_change(self):
        first, *others = versions()
        for android in others:
            self.assertEqual(added(patch(first)), added(patch(android)), android)

    def test_fr30_the_hunk_counts_match_their_lines(self):
        for android in versions():
            counts = None
            for line in patch(android).splitlines() + ["@@ end"]:
                if line.startswith(("@@", "diff --git")):
                    if counts:
                        self.assertEqual(counts[:2], counts[2:4], (android, counts[4]))
                    found = re.match(r"@@ -\d+,(\d+) \+\d+,(\d+) @@", line)
                    counts = [int(found.group(1)), int(found.group(2)), 0, 0, line] if found else None
                elif counts:
                    self.assertIn(line[:1], (" ", "+", "-"), (android, line))
                    counts[2] += line[:1] in (" ", "-")
                    counts[3] += line[:1] in (" ", "+")

    def test_fr30_the_patch_names_the_commit_it_was_made_for(self):
        for android in versions():
            text = patch(android)
            self.assertIn(f"Applies to frameworks/base at\n{COMMITS[android]}", text, android)
            self.assertIn("after 0033", text, android)

    def test_fr30_no_em_dash(self):
        for android in versions():
            self.assertNotIn(chr(0x2014), patch(android), android)


if __name__ == "__main__":
    unittest.main()
