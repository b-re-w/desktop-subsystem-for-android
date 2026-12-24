# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""The Linux boot test's reading of a picture of the desktop.

Run with `uv run scripts/tests/window_picture_test.py`.
"""

import struct
import sys
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / ".github/scripts/kernel-boot"))
from window_picture import judge  # noqa: E402

BACKGROUND = bytes.fromhex("204060")
WIDTH, HEIGHT = 640, 480


class Desktop:
    def __init__(self):
        self.rows = [bytearray(BACKGROUND * WIDTH) for _ in range(HEIGHT)]

    def fill(self, left, top, right, bottom, color):
        for row in self.rows[top:bottom]:
            row[left * 3 : right * 3] = bytes(color) * (right - left)
        return self

    def window(self):
        """An app's window: its page, and a title bar with a name and buttons."""
        self.fill(100, 40, 500, 440, (250, 250, 250))
        return self.fill(110, 50, 200, 60, (20, 20, 20)).fill(440, 50, 490, 60, (20, 20, 20))

    def png(self, kind=0, alpha=False):
        """The picture, with every row stored through one of PNG's filters."""
        pixel, above, data = 4 if alpha else 3, None, bytearray()
        for row in self.rows:
            if alpha:
                row = b"".join(bytes(row[i : i + 3]) + b"\xff" for i in range(0, len(row), 3))
            above = above or bytes(len(row))
            data.append(kind)
            for i, value in enumerate(row):
                left = row[i - pixel] if i >= pixel else 0
                corner = above[i - pixel] if i >= pixel else 0
                near = min((left, above[i], corner), key=lambda one: abs(left + above[i] - corner - one))
                data.append((value - [0, left, above[i], (left + above[i]) // 2, near][kind]) & 255)
            above = row
        header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 6 if alpha else 2, 0, 0, 0)
        chunks = [(b"IHDR", header), (b"IDAT", zlib.compress(bytes(data))), (b"IEND", b"")]
        return b"\x89PNG\r\n\x1a\n" + b"".join(
            struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
            for name, body in chunks
        )


def page():
    desktop = Desktop().window()
    for top in range(120, 400, 40):
        desktop.fill(130, top, 300, top + 12, (30, 30, 30))
    return desktop


class WindowPicture(unittest.TestCase):
    def test_fr51_a_window_with_a_page_is_told(self):
        for kind, alpha in ((0, False), (1, True), (2, False), (3, True), (4, True)):
            shown, what = judge(page().png(kind, alpha), BACKGROUND)
            self.assertTrue(shown, f"filter {kind}, alpha {alpha}: {what}")
            self.assertIn("400x400 with 7 lines", what)

    def test_fr51_an_empty_desktop_is_no_window(self):
        self.assertEqual(judge(Desktop().png(), BACKGROUND), (False, "the desktop has no window on it"))

    def test_fr51_a_pointer_is_no_window(self):
        pointer = Desktop().fill(300, 200, 324, 224, (0, 0, 0))
        self.assertFalse(judge(pointer.png(), BACKGROUND)[0])

    def test_fr51_a_window_that_was_not_drawn_has_no_page(self):
        self.assertFalse(judge(Desktop().window().png(), BACKGROUND)[0])
        black = Desktop().fill(100, 40, 500, 440, (0, 0, 0))
        self.assertFalse(judge(black.png(), BACKGROUND)[0])

    def test_fr51_a_starting_picture_is_no_page(self):
        splash = Desktop().window().fill(260, 200, 340, 280, (0, 90, 200))
        splash.fill(270, 300, 330, 312, (30, 30, 30))
        self.assertFalse(judge(splash.png(), BACKGROUND)[0])


if __name__ == "__main__":
    unittest.main()
