# /// script
# requires-python = ">=3.11"
# dependencies = ["zstandard==0.23.0"]
# ///
"""Makes what the system's disk is published as when it comes in pieces: a file of bundles and its index.

    uv run pack-pieces.py <disk.img> <bundles> <index> [--first <list>] [--needed <list>] [--level <zstd level>]

The disk is the one `dsa-release disk-in-pieces` writes. Each piece of 64 KiB that is anywhere on it is
published once, and one of zeros not at all. `--first` names a file with the numbers of the pieces that a
start of Android reads, one a line, in the order it reads them; they come first in the file of bundles, so
one long request brings them. `--needed` names one with those that some start may need, which come next, and
the others follow in the disk's order. The disk is the same whatever the
order. `direct_mapped_disk/bundles.rs` says what the index looks like, and reads both.
"""

import argparse
import hashlib
import os
import struct
import sys
from concurrent.futures import ThreadPoolExecutor
from itertools import islice
from pathlib import Path

import zstandard

PIECE = 64 << 10
IN_EACH = 4
ZEROS = 0xFFFFFFFF


def pieces_of(path):
    with open(path, "rb") as disk:
        while piece := disk.read(PIECE):
            yield piece


def ordered(count, first):
    """The numbers of the disk's pieces, those in `first` before the others."""
    seen = set()
    for piece in [*first, *range(count)]:
        if not 0 <= piece < count:
            raise ValueError(f"the disk has no piece {piece}")
        if piece not in seen:
            seen.add(piece)
            yield piece


def numbered(sums, first):
    """Which published piece each piece of the disk is, and which piece of the disk each published one is."""
    zeros = hashlib.sha256(bytes(PIECE)).digest()
    published, places, known = [ZEROS] * len(sums), [], {}
    for piece in ordered(len(sums), first):
        if sums[piece] == zeros:
            continue
        if sums[piece] not in known:
            known[sums[piece]] = len(places)
            places.append(piece)
        published[piece] = known[sums[piece]]
    return published, places


def index_bytes(length, published, count, starts, needed, lengths, sums):
    return b"".join([
        b"dsabndl1",
        struct.pack("<QIIII", length, IN_EACH, count, starts, needed),
        struct.pack(f"<{len(published)}I", *published),
        struct.pack(f"<{len(lengths)}I", *lengths),
        # The list of the pieces' sums, as dsx/files/pieces.rs reads it.
        b"dsxsums1",
        struct.pack("<Q", length),
        *sums,
    ])


def pack(disk, bundles, index, first, level, needed=()):
    length = os.path.getsize(disk)
    if length % PIECE:
        raise ValueError(f"{disk} is not a whole number of pieces")
    sums = [hashlib.sha256(piece).digest() for piece in pieces_of(disk)]
    needed = [*first, *needed]
    published, places = numbered(sums, needed)
    groups = [places[at:at + IN_EACH] for at in range(0, len(places), IN_EACH)]

    def compressed(group):
        with open(disk, "rb") as file:
            data = b""
            for piece in group:
                file.seek(piece * PIECE)
                data += file.read(PIECE)
        # The index says how long each is and what is in it, so a frame says neither.
        return zstandard.ZstdCompressor(level=level, write_content_size=False).compress(data)

    lengths = []
    waiting = iter(groups)
    with ThreadPoolExecutor(os.cpu_count()) as workers, open(bundles, "xb") as out:
        # Some at a time, so the memory does not hold all of the file.
        while some := list(islice(waiting, 1024)):
            for bundle in workers.map(compressed, some):
                out.write(bundle)
                lengths.append(len(bundle))
    # They are the first that are published, so the index says only how many.
    starts, some_start = (len({published[piece] for piece in these} - {ZEROS}) for these in (first, needed))
    with open(index, "xb") as out:
        out.write(index_bytes(length, published, len(places), starts, some_start, lengths, sums))
    return {
        "disk": length,
        "bundles": sum(lengths),
        "index": os.path.getsize(index),
        "of zeros": published.count(ZEROS) * PIECE,
        "there more than once": (len(published) - published.count(ZEROS) - len(places)) * PIECE,
        "of a start, compressed": sum(lengths[: -(-starts // IN_EACH)]),
        "that some start may need": some_start * PIECE,
        "that some start may need, compressed": sum(lengths[: -(-some_start // IN_EACH)]),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("disk", type=Path)
    parser.add_argument("bundles", type=Path)
    parser.add_argument("index", type=Path)
    parser.add_argument("--first", type=Path)
    parser.add_argument("--needed", type=Path)
    parser.add_argument("--level", type=int, default=19)
    args = parser.parse_args()
    first, needed = ([int(line) for line in path.read_text().split()] if path else []
                     for path in (args.first, args.needed))
    for what, size in pack(args.disk, args.bundles, args.index, first, args.level, needed).items():
        print(f"{what}: {size / (1 << 20):.1f} MiB")


if __name__ == "__main__":
    sys.exit(main())
