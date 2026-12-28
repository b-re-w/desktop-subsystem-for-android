# /// script
# requires-python = ">=3.11"
# dependencies = ["zstandard==0.23.0"]
# ///
"""The bundles and the index that pack-pieces.py makes of a system disk.

Run with `uv run scripts/tests/pack_pieces_test.py`. The Image test makes the disk from them again with the
host's own code.
"""

import hashlib
import importlib.util
import struct
import tempfile
import unittest
from pathlib import Path

import zstandard

SCRIPT = Path(__file__).resolve().parents[2] / "subsystems/dsa/guest/image/pack-pieces.py"
spec = importlib.util.spec_from_file_location("pack_pieces", SCRIPT)
pack_pieces = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pack_pieces)
PIECE = pack_pieces.PIECE


def piece(number):
    return bytes([number]) * PIECE


class PackPiecesTests(unittest.TestCase):
    # Two pieces of zeros, and the piece 1 twice.
    DISK = [piece(1), piece(0), piece(2), piece(3), piece(1), piece(4), piece(5), piece(6), piece(0)]

    def pack(self, first, needed=()):
        with tempfile.TemporaryDirectory() as folder:
            disk, bundles, index = (Path(folder) / name for name in ("disk", "bundles", "index"))
            disk.write_bytes(b"".join(self.DISK))
            said = pack_pieces.pack(disk, bundles, index, first, 3, needed)
            return bundles.read_bytes(), index.read_bytes(), said

    def disk_from(self, bundles, index):
        """The disk, as the index says it."""
        self.assertEqual(index[:8], b"dsabndl1")
        length, in_each, count, *_ = struct.unpack_from("<QIIII", index, 8)
        pieces = length // PIECE
        published = struct.unpack_from(f"<{pieces}I", index, 32)
        lengths = struct.unpack_from(f"<{-(-count // in_each)}I", index, 32 + 4 * pieces)
        self.assertEqual(sum(lengths), len(bundles))
        at, unpacked = 0, b""
        for size in lengths:
            unpacked += zstandard.ZstdDecompressor().decompress(bundles[at:at + size], max_output_size=in_each * PIECE)
            at += size
        self.assertEqual(len(unpacked), count * PIECE)
        disk = [bytes(PIECE) if one == pack_pieces.ZEROS else unpacked[one * PIECE:(one + 1) * PIECE]
                for one in published]
        sums = index[32 + 4 * (pieces + len(lengths)):]
        self.assertEqual(sums[:16], b"dsxsums1" + struct.pack("<Q", length))
        self.assertEqual(sums[16:], b"".join(hashlib.sha256(one).digest() for one in disk))
        return disk, published

    def test_x_nfr11_the_disk_is_the_same_whatever_comes_first(self):
        for first in ([], [7, 3], [1, 4]):
            bundles, index, said = self.pack(first)
            disk, published = self.disk_from(bundles, index)
            self.assertEqual(disk, self.DISK)
            self.assertEqual(max(one for one in published if one != pack_pieces.ZEROS), 5)
            self.assertEqual(said["of zeros"], 2 * PIECE)
            self.assertEqual(said["there more than once"], PIECE)

    def test_x_nfr11_what_a_start_reads_is_published_first(self):
        _, published = self.disk_from(*self.pack([7, 3])[:2])
        self.assertEqual((published[7], published[3], published[0]), (0, 1, 2))
        # How many those are, one of zeros and one that is there twice counted as nothing more.
        for first, count in (([7, 3], 2), ([], 0), ([0, 4, 1], 1)):
            self.assertEqual(struct.unpack_from("<II", self.pack(first)[1], 24), (count, count))
        # What some start may need comes next, and what a start reads is among it.
        bundles, index, _ = self.pack([7, 3], [3, 0, 5])
        disk, published = self.disk_from(bundles, index)
        self.assertEqual((disk, struct.unpack_from("<II", index, 24)), (self.DISK, (2, 4)))
        self.assertEqual((published[7], published[3], published[0], published[5]), (0, 1, 2, 3))
        self.assertGreater(self.pack([7, 3])[2]["of a start, compressed"], 0)
        with self.assertRaises(ValueError):
            self.pack([9])


if __name__ == "__main__":
    unittest.main()
