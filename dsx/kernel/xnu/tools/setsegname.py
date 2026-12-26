# SPDX-License-Identifier: Apache-2.0
"""Renames the segment of an object file's sections, as SETUP/setsegname does on macOS.

    setsegname.py [-s OLD] [-i IGNORE] -n NEW -o <output> <object>

Every section that is not for a debugger gets the segment NEW. With -s only those in the
segment OLD do, and with -i those in the segment IGNORE stay.
"""

import argparse
import struct
import sys

MH_MAGIC_64 = 0xFEEDFACF
LC_SEGMENT_64 = 0x19
S_ATTR_DEBUG = 0x02000000


def rename(data, new, only=None, ignore=None):
    magic, _, _, _, commands = struct.unpack_from("<5I", data, 0)
    if magic != MH_MAGIC_64:
        raise ValueError("not a 64 bit Mach-O file")
    at = 32
    for _ in range(commands):
        command, size = struct.unpack_from("<2I", data, at)
        if command == LC_SEGMENT_64:
            sections = struct.unpack_from("<I", data, at + 64)[0]
            for index in range(sections):
                section = at + 72 + 80 * index
                segment = data[section + 16 : section + 32].rstrip(b"\0")
                flags = struct.unpack_from("<I", data, section + 64)[0]
                if flags & S_ATTR_DEBUG or segment == ignore or (only and segment != only):
                    continue
                data[section + 16 : section + 32] = new.ljust(16, b"\0")
        at += size


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-s", dest="old")
    parser.add_argument("-i", dest="ignore")
    parser.add_argument("-n", dest="new", required=True)
    parser.add_argument("-o", dest="output", required=True)
    parser.add_argument("object")
    given = parser.parse_args()

    if len(given.new) > 16:
        sys.exit("a segment's name has at most 16 letters")
    with open(given.object, "rb") as file:
        data = bytearray(file.read())
    rename(
        data,
        given.new.encode(),
        given.old.encode() if given.old else None,
        given.ignore.encode() if given.ignore else None,
    )
    with open(given.output, "wb") as file:
        file.write(data)


if __name__ == "__main__":
    main()
