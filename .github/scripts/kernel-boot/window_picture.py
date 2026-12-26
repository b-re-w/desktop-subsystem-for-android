# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Says whether a picture of the desktop shows an app's window with its content.

Usage: uv run .github/scripts/kernel-boot/window_picture.py <picture.png> <background, rrggbb>

The desktop is one plain color and has nothing else on it, so what is not that color is the window.
Below its title bar, an app's page has lines of text or icons with free rows between them; a window
that was not drawn has none, and one that still shows its app's starting picture has one or two. It
ends with 0 where the window shows a page, and with 1, saying what is there instead, where not.
"""

import struct
import sys
import zlib
from collections import Counter
from pathlib import Path

# A task's window is never this small, and the pointer or a notice is.
SMALLEST_WINDOW = 200
# The host's title bar, with room to spare: its text and buttons are not the app's.
TITLE_BAR = 56
# How far a pixel is from its row's own color to count as text or an icon, of 255.
INK = 60
# How many pixels of a row have to be so.
INK_PIXELS = 4
# A starting picture is an icon, at most with a name below it.
FEWEST_LINES = 4


def rows_of(png: bytes) -> tuple[int, list[bytes]]:
    """The width and the rows of an 8 bit RGB or RGBA picture, three bytes a pixel."""
    if png[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG picture")
    at, packed, header = 8, bytearray(), None
    while at < len(png):
        size, kind = struct.unpack_from(">I4s", png, at)
        if kind == b"IHDR":
            header = struct.unpack_from(">IIBBBBB", png, at + 8)
        elif kind == b"IDAT":
            packed += png[at + 8 : at + 8 + size]
        at += size + 12
    if header is None:
        raise ValueError("the picture has no header")
    width, height, depth, color, _, _, interlaced = header
    if depth != 8 or color not in (2, 6) or interlaced:
        raise ValueError(f"a picture of depth {depth} and color type {color} is not read")
    pixel = 3 if color == 2 else 4
    stride = width * pixel
    data, before, rows = zlib.decompress(bytes(packed)), bytes(stride), []
    for y in range(height):
        start = y * (stride + 1)
        row = unfiltered(data[start], bytearray(data[start + 1 : start + 1 + stride]), before, pixel)
        rows.append(row if pixel == 3 else without_alpha(row))
        before = row
    return width, rows


def unfiltered(kind: int, row: bytearray, above: bytes, pixel: int) -> bytes:
    if kind == 1:
        for i in range(pixel, len(row)):
            row[i] = (row[i] + row[i - pixel]) & 255
    elif kind == 2:
        for i in range(len(row)):
            row[i] = (row[i] + above[i]) & 255
    elif kind == 3:
        for i in range(len(row)):
            left = row[i - pixel] if i >= pixel else 0
            row[i] = (row[i] + (left + above[i]) // 2) & 255
    elif kind == 4:
        for i in range(len(row)):
            left, corner = (row[i - pixel], above[i - pixel]) if i >= pixel else (0, 0)
            guess = left + above[i] - corner
            by_left, by_above, by_corner = abs(guess - left), abs(guess - above[i]), abs(guess - corner)
            if by_left <= by_above and by_left <= by_corner:
                near = left
            else:
                near = above[i] if by_above <= by_corner else corner
            row[i] = (row[i] + near) & 255
    elif kind != 0:
        raise ValueError(f"filter {kind} is not one of PNG's")
    return bytes(row)


def without_alpha(row: bytes) -> bytes:
    kept = bytearray(len(row) // 4 * 3)
    for channel in range(3):
        kept[channel::3] = row[channel::4]
    return bytes(kept)


def window_of(width: int, rows: list[bytes], background: bytes) -> tuple[int, int, int, int] | None:
    """The left, top, right and bottom of what is not the desktop's color."""
    empty, left, right, drawn = background * width, width, 0, []
    for y, row in enumerate(rows):
        if row == empty:
            continue
        drawn.append(y)
        first = next(x for x in range(width) if row[x * 3 : x * 3 + 3] != background)
        last = next(x for x in range(width, 0, -1) if row[x * 3 - 3 : x * 3] != background)
        left, right = min(left, first), max(right, last)
    return (left, drawn[0], right, drawn[-1] + 1) if drawn else None


def lines_of(rows: list[bytes], window: tuple[int, int, int, int]) -> int:
    """How many lines of text or icons the window has below its title bar."""
    left, top, right, bottom = window
    # The window's own edge, its shadow and its round corners are no content.
    side = (right - left) // 20
    lines, in_line = 0, False
    for row in rows[top + TITLE_BAR : bottom - side]:
        part = row[(left + side) * 3 : (right - side) * 3]
        pixels = Counter(zip(part[0::3], part[1::3], part[2::3]))
        (own, _), = pixels.most_common(1)
        ink = sum(
            count
            for color, count in pixels.items()
            if max(abs(color[i] - own[i]) for i in range(3)) >= INK
        )
        if ink >= INK_PIXELS and not in_line:
            lines += 1
        in_line = ink >= INK_PIXELS
    return lines


def judge(png: bytes, background: bytes) -> tuple[bool, str]:
    """Whether the picture shows a window with a page, and what it shows."""
    width, rows = rows_of(png)
    window = window_of(width, rows, background)
    if window is None:
        return False, "the desktop has no window on it"
    size = (window[2] - window[0], window[3] - window[1])
    if min(size) < SMALLEST_WINDOW:
        return False, f"what is on the desktop is {size[0]}x{size[1]}, which is no app's window"
    lines = lines_of(rows, window)
    if lines < FEWEST_LINES:
        return False, f"the window of {size[0]}x{size[1]} shows no page: {lines} lines of text or icons"
    return True, f"a window of {size[0]}x{size[1]} with {lines} lines of text or icons"


if __name__ == "__main__":
    shown, what = judge(Path(sys.argv[1]).read_bytes(), bytes.fromhex(sys.argv[2]))
    print(what)
    sys.exit(0 if shown else 1)
