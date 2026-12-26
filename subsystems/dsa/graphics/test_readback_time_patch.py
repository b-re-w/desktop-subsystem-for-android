"""The log says where the time of a capture's read back goes: the host's read, or the write into
the buffer (guest Mesa patch 0030)."""

import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
PATCH = next((HERE.parents[2] / "patches/mesa/guest").glob("0030-*.patch"))


class ReadBackTime(unittest.TestCase):
    def setUp(self):
        lines = PATCH.read_text(encoding="utf-8").splitlines()
        self.after = "\n".join(l[1:] for l in lines
                               if l[:1] in "+ " and not l.startswith("+++"))

    def test_nfr4_a_captures_read_back_says_its_time_and_the_hosts_share_of_it(self):
        self.assertIn("in %.1f ms, ", self.after)
        self.assertIn("%.1f ms of them the host's read", self.after)
        self.assertIn("tookMs,\n                          hostMs);", self.after)

    def test_nfr4_the_hosts_time_ends_before_the_write_into_the_buffer(self):
        asked = self.after.index("const auto asked =")
        read = self.after.index("rcEnc->rcReadColorBufferDMA(")
        ended = self.after.index("*hostMs =")
        write = self.after.index("writeThroughGralloc(")
        self.assertEqual(sorted((asked, read, ended, write)), [asked, read, ended, write])


if __name__ == "__main__":
    unittest.main()
