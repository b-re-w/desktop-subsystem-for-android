"""Tests for the framework patch that says where the time of each step of the start went."""

import re
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE / "patches/frameworks/base"


def added(android):
    found = list((BASE / android).glob("0050-*.patch"))
    assert len(found) == 1, (android, found)
    text = found[0].read_text(encoding="utf-8")
    body = text[text.index("\n@@ "):].splitlines()
    return [line[1:] for line in body if line.startswith("+")], [line[1:] for line in body if line.startswith("-")]


class BootRecordPatchTests(unittest.TestCase):
    def test_nfr4_both_versions_record_the_same(self):
        self.assertEqual(added("android16"), added("android17"))

    def test_nfr4_nothing_is_recorded_unless_asked(self):
        lines, removed = added("android17")
        self.assertEqual(removed, [])
        text = "\n".join(lines)
        self.assertIn('"1".equals(SystemProperties.get("ro.boot.hardware.dsa_boot_trace"))', text)
        # The same word as the image's script.
        rc = (HERE.parent / "image/dsa-trace.rc").read_text(encoding="utf-8")
        self.assertIn("property:ro.boot.hardware.dsa_boot_trace=1", rc)
        for use in ("mBegun.add(", "record();", "new ArrayList<>()", "other.mBegun.size()"):
            line = next(line for line in lines if use in line)
            self.assertRegex(line, r"if \(RECORD\)|RECORD \?")

    def test_nfr4_the_values_are_those_the_kernel_puts_there(self):
        """The minor faults, the major faults and the kernel's time: values 10, 12 and 15."""
        text = "\n".join(added("android17")[0])
        values = re.findall(r"^            (Process\.PROC_SPACE_TERM.*),$", text, re.M)
        self.assertEqual([at for at, value in enumerate(values, 1) if "OUT_LONG" in value], [10, 12, 15])
        self.assertIn("PROC_PARENS", values[1])

    def test_nfr4_the_tool_reads_the_lines(self):
        text = "\n".join(added("android17")[0])
        line = re.search(r'"(step tag=[^"]+)"', text)[1]
        for value in ("%s", "0", "21300", "196.300", "120.400", "40", "312", "2", "StartX"):
            line = re.sub(r"%(s|d|\.3f)", value.replace("%s", "Tag"), line, count=1)
        sys.path.insert(0, str(HERE.parents[3] / "scripts/tests"))
        import boot_record_test
        _, steps = boot_record_test.record.read([f"I/BootRecord(  804): {line}"])
        self.assertEqual((steps[0].name, steps[0].values), ("StartX", {
            "tag": "Tag", "level": "0", "at": "21300", "ms": "196.300", "ran": "120.400", "kernel": "40",
            "faults": "312", "disk": "2"}))


if __name__ == "__main__":
    unittest.main()
