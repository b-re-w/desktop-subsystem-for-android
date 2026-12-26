# SPDX-License-Identifier: Apache-2.0
"""Writes a program for the guest that says one line and ends, for a test of the kernel's start.

    first_program.py <output>

It is a Mach-O file for x86_64 without libraries: the kernel can run it before there is a loader of
libraries, as the one file of its root (--first-files).
"""

import pathlib
import struct
import sys

SAYS = b"dsx: this line is a program's\n"

START = 0x1_0000_0000
SIZE = 0x1000

LC_SEGMENT_64 = 0x19
LC_UNIXTHREAD = 0x5
READ_EXECUTE = 5
UNIX_CALL = 0x200_0000
EXIT, WRITE = 1, 4


def segment(name, address, size, file_size, protection):
    return struct.pack(
        "<II16sQQQQiiII", LC_SEGMENT_64, 72, name, address, size, 0, file_size, protection,
        protection, 0, 0,
    )


def thread(entry):
    """The registers at the start (x86_THREAD_STATE64). A stack pointer of 0 asks for a stack."""
    registers = [0] * 21
    registers[16] = entry
    return struct.pack("<IIII21Q", LC_UNIXTHREAD, 16 + 21 * 8, 4, 42, *registers)


def code():
    """write(1, SAYS, its length), exit(0), and nothing after that."""
    def assemble(text_at):
        return b"".join([
            b"\xb8", struct.pack("<I", UNIX_CALL | WRITE),  # mov eax, write
            b"\xbf", struct.pack("<I", 1),  # mov edi, 1
            b"\x48\x8d\x35", struct.pack("<i", text_at - 17),  # lea rsi, [rip + the text]
            b"\xba", struct.pack("<I", len(SAYS)),  # mov edx, its length
            b"\x0f\x05",  # syscall
            b"\xb8", struct.pack("<I", UNIX_CALL | EXIT),  # mov eax, exit
            b"\x31\xff",  # xor edi, edi
            b"\x0f\x05",  # syscall
            b"\x0f\x0b",  # ud2
        ])

    return assemble(len(assemble(0))) + SAYS


def program():
    size_of_commands = 2 * 72 + 16 + 21 * 8
    entry = 32 + size_of_commands
    commands = segment(b"__PAGEZERO", 0, START, 0, 0)
    commands += segment(b"__TEXT", START, SIZE, SIZE, READ_EXECUTE)
    commands += thread(START + entry)
    assert len(commands) == size_of_commands
    # For every x86_64, an executable (2) with 3 commands, and nothing undefined in it (1).
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, 0x0100_0007, 0x8000_0003, 2, 3, len(commands), 1, 0)
    return (header + commands + code()).ljust(SIZE, b"\0")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: first_program.py <output>")
    pathlib.Path(sys.argv[1]).write_bytes(program())
