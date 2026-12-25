# SPDX-License-Identifier: Apache-2.0
"""Puts the linked kernel into the kind of file the host loads a kernel from.

    macho_to_elf.py <linked kernel> <image>

The kernel is compiled and linked as Mach-O, because its own code reads the Mach-O header of
its image (segments and sections by name). The host's loader reads position independent ELF
files whose only relocation is "the image's address plus a constant" (dsx/kernel/image.rs).
The image that comes out has every segment at the address it was linked at, the Mach-O header
included, and a relocation for each address in it: those the linker lists for dyld, and those
the header itself holds, which a boot loader would have moved. The header's word that Mach-O keeps
free says how many pages of memory the image takes, its relocations included: the kernel's
free memory begins after them.

The host reads the relocations before it enters the kernel, and nobody does after it.
"""

import argparse
import struct
import sys
from dataclasses import dataclass, field

PAGE = 4096
# What the start of the kernel's memory is a multiple of: the piece in which Windows gives and
# shows memory, and more than any section asks for.
BLOCK = 64 * 1024
# Where the kernel's stacks are (cpu_data.h): how long each is, how far it begins after a multiple of
# that, how far below its end the words for interrupts and for the processor are, and that the
# stacks are among the kernel's mappings.
STACKS = (16384, 4096, 16, 24, 1)

MH_MAGIC_64 = 0xFEEDFACF
CPU_X86_64 = 0x01000007
LC_SEGMENT_64 = 0x19
LC_DYLD_INFO = 0x22
LC_DYLD_INFO_ONLY = 0x80000022
LC_MAIN = 0x80000028
LC_DYLD_CHAINED_FIXUPS = 0x80000034
LC_LOAD_DYLIB = 0xC
ZERO_FILLED = (0x1, 0xC, 0x12)
# A section that is code, or has any.
INSTRUCTIONS = 0x80000400

READ, WRITE, EXECUTE = 1, 2, 4

RELATIVE_X86_64 = 8


class NotAKernel(Exception):
    pass


@dataclass
class Segment:
    name: str
    address: int
    size: int
    protection: int
    contents: bytearray = field(repr=False)


def name_at(data, at):
    return data[at : at + 16].rstrip(b"\0").decode()


def uleb(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if not byte & 0x80:
            return value, at


def rebases(opcodes, segments):
    """The addresses of every pointer the linker's list for dyld says to move."""
    places = []
    at = 0
    kind = None
    address = 0

    def rebase(count, step):
        nonlocal address
        if kind != 1:
            raise NotAKernel(f"a rebase of kind {kind}, and only whole pointers can be moved")
        for _ in range(count):
            places.append(address)
            address = (address + step) & 0xFFFFFFFFFFFFFFFF

    while at < len(opcodes):
        opcode, low = opcodes[at] & 0xF0, opcodes[at] & 0x0F
        at += 1
        if opcode == 0x00:  # done
            break
        if opcode == 0x10:  # set type
            kind = low
        elif opcode == 0x20:  # set segment and offset
            offset, at = uleb(opcodes, at)
            address = segments[low].address + offset
        elif opcode == 0x30:  # add address
            offset, at = uleb(opcodes, at)
            address = (address + offset) & 0xFFFFFFFFFFFFFFFF
        elif opcode == 0x40:  # add pointers
            address += low * 8
        elif opcode == 0x50:  # rebase a number of times
            rebase(low, 8)
        elif opcode == 0x60:
            count, at = uleb(opcodes, at)
            rebase(count, 8)
        elif opcode == 0x70:  # rebase, then add address
            offset, at = uleb(opcodes, at)
            rebase(1, 8 + offset)
        elif opcode == 0x80:  # rebase a number of times with something between
            count, at = uleb(opcodes, at)
            skip, at = uleb(opcodes, at)
            rebase(count, 8 + skip)
        else:
            raise NotAKernel(f"an unknown rebase opcode {opcode:#x}")
    return places


def read_kernel(data):
    """The segments of a linked kernel, the addresses to move, and its entry."""
    magic, cpu, _, _, commands, commands_size = struct.unpack_from("<6I", data, 0)
    if magic != MH_MAGIC_64 or cpu != CPU_X86_64:
        raise NotAKernel("it is not a Mach-O file of x86-64")
    header_size = 32 + commands_size

    segments, header_addresses, entry, moved = [], [], None, b""
    linkedit_at = None
    at = 32
    for _ in range(commands):
        command, size = struct.unpack_from("<2I", data, at)
        if command == LC_SEGMENT_64:
            address, memory, offset, in_file = struct.unpack_from("<4Q", data, at + 24)
            _, protection, sections = struct.unpack_from("<3I", data, at + 56)
            segment = Segment(name_at(data, at + 8), address, memory, protection, bytearray(memory))
            if segment.name == "__LINKEDIT":
                # Behind the data, and the linker lets nobody choose. The kernel goes by its header.
                segment.protection = READ | WRITE
                linkedit_at = at
            header_addresses.append(at + 24)
            if sections == 0:
                segment.contents[:in_file] = data[offset : offset + in_file]
            if offset == 0 and in_file:
                segment.contents[:header_size] = data[:header_size]
            for index in range(sections):
                section = at + 72 + 80 * index
                section_address, length = struct.unpack_from("<2Q", data, section + 32)
                section_offset, _, _, _, flags = struct.unpack_from("<5I", data, section + 48)
                header_addresses.append(section + 32)
                if flags & INSTRUCTIONS and not protection & EXECUTE:
                    raise NotAKernel(
                        f"{segment.name},{name_at(data, section)} is code, and its segment cannot be run"
                    )
                if flags & 0xFF in ZERO_FILLED or not length:
                    continue
                start = section_address - address
                if start < 0 or start + length > memory:
                    raise NotAKernel(f"a section of {segment.name} is outside of it")
                # By section and not by segment: a section that is aligned to more than a page
                # is not as far into its segment's part of the file as into its memory.
                segment.contents[start : start + length] = data[
                    section_offset : section_offset + length
                ]
            segments.append(segment)
        elif command in (LC_DYLD_INFO, LC_DYLD_INFO_ONLY):
            words = struct.unpack_from("<10I", data, at + 8)
            rebase_at, rebase_size, _, bind, _, weak_bind, _, lazy_bind = words[:8]
            if bind or weak_bind or lazy_bind:
                raise NotAKernel("it asks for symbols of another image")
            moved = data[rebase_at : rebase_at + rebase_size]
        elif command == LC_MAIN:
            entry = struct.unpack_from("<Q", data, at + 8)[0]
        elif command == LC_DYLD_CHAINED_FIXUPS:
            raise NotAKernel("its addresses are in chains (-no_fixup_chains)")
        elif command == LC_LOAD_DYLIB:
            raise NotAKernel("it needs a library")
        at += size

    text = next((segment for segment in segments if segment.name == "__TEXT"), None)
    if text is None or entry is None:
        raise NotAKernel("it has no __TEXT or no entry")
    if linkedit_at is not None:
        struct.pack_into("<2I", text.contents, linkedit_at + 56, READ | WRITE, READ | WRITE)
    places = rebases(moved, segments)
    places += [text.address + offset for offset in header_addresses]
    return segments, places, text.address + entry


def up(value, to):
    return (value + to - 1) // to * to


def word_at(segments, address):
    for segment in segments:
        start = address - segment.address
        if 0 <= start and start + 8 <= segment.size:
            return struct.unpack_from("<Q", segment.contents, start)[0]
    raise NotAKernel(f"an address to move at {address:#x}, outside of the image")


def check_parts(segments):
    """Refuses an image whose code, or whose read-only data, is not in one piece.

    The host tells a program's compartment where the kernel's code is and where its read-only data
    is as one range each, from the first such segment to the last (dsx/kernel/start.rs). What lies
    between two of them would be code or not writable there, whatever it is here.
    """
    segments = sorted(segments, key=lambda segment: segment.address)
    for segment in segments:
        if segment.protection & WRITE and segment.protection & EXECUTE:
            raise NotAKernel(f"{segment.name} can be written and run")
    for what, protection in (("run", EXECUTE), ("only read", 0)):
        kinds = [segment.protection & (WRITE | EXECUTE) == protection for segment in segments]
        if True not in kinds:
            continue
        first = kinds.index(True)
        last = len(kinds) - 1 - kinds[::-1].index(True)
        for between, kind in zip(segments[first:last], kinds[first:last]):
            if not kind:
                raise NotAKernel(
                    f"{between.name} is between {segments[first].name} and {segments[last].name}, "
                    f"which are {what}, and is not"
                )


def write_image(segments, places, entry):
    segments = [segment for segment in segments if segment.size]
    end = up(max(segment.address + segment.size for segment in segments), PAGE)

    places = sorted(set(places))
    table = b"".join(
        struct.pack("<3Q", place, RELATIVE_X86_64, word_at(segments, place)) for place in places
    )
    dynamic_size = 4 * 16
    dynamic = struct.pack(
        "<8Q", 7, end + dynamic_size, 8, len(table), 9, 24, 0, 0
    )
    relocations = Segment(
        "relocations", end, dynamic_size + len(table), READ | WRITE, bytearray(dynamic + table)
    )
    pages = up(end + relocations.size, PAGE) // PAGE
    first = next((segment for segment in segments if segment.address == 0), None)
    if first is None or struct.unpack_from("<I", first.contents)[0] != MH_MAGIC_64:
        raise NotAKernel("its header is not the image's first byte")
    struct.pack_into("<I", first.contents, 28, pages)
    segments = segments + [relocations]
    check_parts(segments)

    note = struct.pack("<3I4sQ", 4, 8, 1, b"DSX\0", BLOCK)
    note += struct.pack("<3I4s5Q", 4, 40, 2, b"DSX\0", *STACKS)
    count = len(segments) + 2
    headers_end = 64 + 56 * count
    out = bytearray(headers_end)
    note_at = len(out)
    out += note

    headers = []
    for segment in segments:
        kept = len(segment.contents.rstrip(b"\0"))
        at = up(len(out), BLOCK)
        out += bytes(at - len(out)) + segment.contents[:kept]
        flags = (
            (4 if segment.protection & READ else 0)
            | (2 if segment.protection & WRITE else 0)
            | (1 if segment.protection & EXECUTE else 0)
        )
        headers.append(
            (1, flags, at, segment.address, segment.address, kept, segment.size, PAGE)
        )
    dynamic_file = headers[-1][2]
    headers.append((2, 4, dynamic_file, end, end, dynamic_size, dynamic_size, 8))
    headers.append((4, 4, note_at, 0, 0, len(note), len(note), 4))
    for index, header in enumerate(headers):
        struct.pack_into("<2I6Q", out, 64 + 56 * index, *header)
    struct.pack_into(
        "<4s5B7x2HI3QI6H",
        out,
        0,
        b"\x7fELF",
        2,
        1,
        1,
        0,
        0,
        3,
        62,
        1,
        entry,
        64,
        0,
        0,
        64,
        56,
        count,
        64,
        0,
        0,
    )
    return bytes(out), len(places)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kernel")
    parser.add_argument("image")
    given = parser.parse_args()
    with open(given.kernel, "rb") as file:
        data = file.read()
    try:
        segments, places, entry = read_kernel(data)
        image, moved = write_image(segments, places, entry)
    except NotAKernel as why:
        sys.exit(f"{given.kernel}: {why}")
    with open(given.image, "wb") as file:
        file.write(image)
    for segment in segments:
        print(f"{segment.address:#010x} {segment.size:#010x} {segment.name}")
    print(f"entry {entry:#x}, {moved} addresses to move")


if __name__ == "__main__":
    main()
