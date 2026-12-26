#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
"""Links the kernel of WebAssembly: from the kernel's objects to vmlinux.wasm.

The kernel's own link puts every table of the kernel together by a linker script (vmlinux.lds):
which sections follow each other, and which symbols stand before and after them. LLVM's linker for
WebAssembly reads no such script. So this does that part itself:

1. wasm-ld makes one object of all the kernel's, and concatenates the sections of one name.
2. The script's rules say where each section goes. This writes the object again with all of its data
   in one piece in that order, its symbols and relocations moved along, and the script's symbols
   defined.
3. wasm-ld links that to a module, with its memory and its stack as the host gives them.
4. The code is compiled for addresses of 64 bits, as the kernel is written. Binaryen lowers them to a
   memory with addresses of 32 bits, which is what browsers run fastest and what a tab can have.

Code is not in WebAssembly's memory, so the script's parts for it are empty.

    link.py --out <the kernel's output folder> [--llvm-suffix -22]

It makes vmlinux.wasm and System.map (the address of each symbol of the data) in that folder. It
fails when a section has no rule, when a rule is not understood, and when the linked module does
not have the kernel's data where the script put it.
"""
import argparse
import bisect
import fnmatch
import pathlib
import re
import subprocess
import sys

PAGE = 4096
# Everything in the script counts from 0. The kernel's data begins behind the stack that the module
# has until the kernel moves to its first task's.
BASE = 64 << 10
# The indexes of functions begin above every small number: a pointer to one is never mistaken for
# an offset, an error number or NULL.
TABLE_BASE = 1 << 16


def fail(message):
    sys.exit(f"link.py: {message}")


# --- WebAssembly's objects -------------------------------------------------------------------

TYPE_CUSTOM, TYPE_CODE, TYPE_DATA, TYPE_DATA_COUNT = 0, 10, 11, 12
# The part of the section "name" that names the data segments.
NAMES_OF_SEGMENTS = 9
SEGMENT_INFO, SYMBOL_TABLE, COMDAT_INFO = 5, 8, 7
KIND_DATA, KIND_SECTION = 1, 3
WEAK, LOCAL, UNDEFINED, EXPLICIT_NAME = 1, 2, 0x10, 0x40
# The relocations that carry a number to add, and the size of what each changes in data.
WITH_ADDEND = {3, 4, 5, 8, 9, 11, 14, 15, 16, 17, 21, 22, 23, 25}


class Reader:
    def __init__(self, data, at=0):
        self.data, self.at = data, at

    def byte(self):
        self.at += 1
        return self.data[self.at - 1]

    def unsigned(self):
        value = shift = 0
        while True:
            byte = self.byte()
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value

    def signed(self):
        value = shift = 0
        while True:
            byte = self.byte()
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value - (1 << shift) if byte & 0x40 else value

    def take(self, size):
        self.at += size
        return self.data[self.at - size : self.at]

    def name(self):
        return self.take(self.unsigned()).decode()


def unsigned(value):
    out = bytearray()
    while value >= 0x80:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def signed(value):
    out = bytearray()
    while not -0x40 <= value < 0x40:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value & 0x7F)
    return bytes(out)


def text(value):
    value = value.encode()
    return unsigned(len(value)) + value


class Segment:
    def __init__(self, data, at):
        self.data, self.at = data, at  # the bytes, and where they are in the section
        self.name, self.align, self.flags = None, 1, 0
        self.address = None


class Symbol:
    def __init__(self, kind, flags):
        self.kind, self.flags = kind, flags
        self.name = self.index = None
        self.offset = self.size = 0


class Object:
    """What the link changes of a relocatable object, and everything else of it as it is."""

    def __init__(self, data):
        if data[:8] != b"\0asm\1\0\0\0":
            fail("the linked object is not WebAssembly's")
        reader = Reader(data, 8)
        self.sections = []
        while reader.at < len(data):
            kind = reader.byte()
            body = reader.take(reader.unsigned())
            name = Reader(body).name() if kind == TYPE_CUSTOM else None
            self.sections.append([kind, name, body])
        self.segments = self.read_segments(self.body(TYPE_DATA))
        self.symbols, self.others = [], []
        self.read_linking(self.body(TYPE_CUSTOM, "linking"))
        self.relocations = self.read_relocations(self.body(TYPE_CUSTOM, "reloc.DATA"))

    def find(self, kind, name=None):
        found = [i for i, section in enumerate(self.sections) if section[0] == kind and section[1] == name]
        if len(found) != 1:
            fail(f"the object has {len(found)} sections of kind {kind} {name or ''}, not one")
        return found[0]

    def body(self, kind, name=None):
        return self.sections[self.find(kind, name)][2]

    @staticmethod
    def read_segments(body):
        reader, segments = Reader(body), []
        for _ in range(reader.unsigned()):
            flags = reader.unsigned()
            if flags & 2:
                reader.unsigned()
            if not flags & 1:
                if reader.byte() not in (0x41, 0x42):
                    fail("a segment's place in the object is not a number")
                reader.signed()
                reader.byte()
            size = reader.unsigned()
            at = reader.at
            segments.append(Segment(reader.take(size), at))
        return segments

    def read_linking(self, body):
        reader = Reader(body)
        reader.name()
        if reader.unsigned() != 2:
            fail("the object's linking section has another version than 2")
        while reader.at < len(body):
            kind = reader.byte()
            part = reader.take(reader.unsigned())
            inner = Reader(part)
            if kind == SEGMENT_INFO:
                if inner.unsigned() != len(self.segments):
                    fail("the object names another number of segments than it has")
                for segment in self.segments:
                    segment.name = inner.name()
                    segment.align = 1 << inner.unsigned()
                    segment.flags = inner.unsigned()
            elif kind == SYMBOL_TABLE:
                self.symbols = [self.read_symbol(inner) for _ in range(inner.unsigned())]
            elif kind == COMDAT_INFO:
                fail("the object has COMDATs, which the kernel's C has no use for")
            else:
                self.others.append((kind, part))

    @staticmethod
    def read_symbol(reader):
        symbol = Symbol(reader.byte(), reader.unsigned())
        if symbol.kind == KIND_DATA:
            symbol.name = reader.name()
            if not symbol.flags & UNDEFINED:
                symbol.index, symbol.offset, symbol.size = (reader.unsigned() for _ in range(3))
        else:
            symbol.index = reader.unsigned()
            if symbol.kind != KIND_SECTION and (not symbol.flags & UNDEFINED or symbol.flags & EXPLICIT_NAME):
                symbol.name = reader.name()
        return symbol

    def read_relocations(self, body):
        reader = Reader(body)
        reader.name()
        if reader.unsigned() != self.find(TYPE_DATA):
            fail("reloc.DATA is of another section")
        found = []
        for _ in range(reader.unsigned()):
            kind, at, index = reader.byte(), reader.unsigned(), reader.unsigned()
            found.append((at, kind, index, reader.signed() if kind in WITH_ADDEND else None))
        return found

    def write(self):
        """The object with `segments`, `symbols` and `relocations` as they are now."""
        body, places = bytearray(unsigned(len(self.segments))), []
        for segment in self.segments:
            body += b"\0\x42" + signed(segment.address) + b"\x0b" + unsigned(len(segment.data))
            places.append(len(body))
            body += segment.data
        self.sections[self.find(TYPE_DATA)][2] = bytes(body)
        # An object has it only when its code names a segment by its number.
        for section in self.sections:
            if section[0] == TYPE_DATA_COUNT:
                section[2] = unsigned(len(self.segments))

        # The names of the segments are of those there were. The functions' names stay as they are.
        for section in self.sections:
            if section[0] == TYPE_CUSTOM and section[1] == "name":
                reader = Reader(section[2])
                reader.name()
                kept = bytearray(text("name"))
                while reader.at < len(section[2]):
                    kind, part = reader.byte(), reader.take(reader.unsigned())
                    if kind != NAMES_OF_SEGMENTS:
                        kept += bytes([kind]) + unsigned(len(part)) + part
                section[2] = bytes(kept)

        info = unsigned(len(self.segments))
        for segment in self.segments:
            info += text(segment.name) + unsigned(segment.align.bit_length() - 1) + unsigned(segment.flags)
        table = bytearray(unsigned(len(self.symbols)))
        for symbol in self.symbols:
            table += bytes([symbol.kind]) + unsigned(symbol.flags)
            if symbol.kind == KIND_DATA:
                table += text(symbol.name)
                if not symbol.flags & UNDEFINED:
                    table += unsigned(symbol.index) + unsigned(symbol.offset) + unsigned(symbol.size)
            else:
                table += unsigned(symbol.index)
                if symbol.name is not None:
                    table += text(symbol.name)
        linking = bytearray(text("linking") + unsigned(2))
        for kind, part in [(SEGMENT_INFO, info), (SYMBOL_TABLE, bytes(table)), *self.others]:
            linking += bytes([kind]) + unsigned(len(part)) + part
        self.sections[self.find(TYPE_CUSTOM, "linking")][2] = bytes(linking)

        relocations = bytearray(text("reloc.DATA") + unsigned(self.find(TYPE_DATA)) + unsigned(len(self.relocations)))
        for segment, at, kind, index, addend in sorted(self.relocations):
            relocations += bytes([kind]) + unsigned(places[segment] + at) + unsigned(index)
            if addend is not None:
                relocations += signed(addend)
        self.sections[self.find(TYPE_CUSTOM, "reloc.DATA")][2] = bytes(relocations)

        out = bytearray(b"\0asm\1\0\0\0")
        for kind, _, section in self.sections:
            out += bytes([kind]) + unsigned(len(section)) + section
        return bytes(out)


# --- The linker script ------------------------------------------------------------------------

TOKEN = re.compile(r"\s*(0[xX][0-9a-fA-F]+|\d+[KM]?|[A-Za-z_.$][\w.$]*|<<|>>|<=|>=|==|!=|&&|\|\||\"[^\"]*\"|.)", re.S)
BINARY = [["||"], ["&&"], ["|"], ["&"], ["==", "!="], ["<", "<=", ">", ">="], ["<<", ">>"], ["+", "-"], ["*", "/", "%"]]
OPERATIONS = {
    "||": lambda a, b: int(bool(a) or bool(b)), "&&": lambda a, b: int(bool(a) and bool(b)),
    "|": lambda a, b: a | b, "&": lambda a, b: a & b,
    "==": lambda a, b: int(a == b), "!=": lambda a, b: int(a != b),
    "<": lambda a, b: int(a < b), "<=": lambda a, b: int(a <= b),
    ">": lambda a, b: int(a > b), ">=": lambda a, b: int(a >= b),
    "<<": lambda a, b: a << b, ">>": lambda a, b: a >> b,
    "+": lambda a, b: a + b, "-": lambda a, b: a - b,
    "*": lambda a, b: a * b, "/": lambda a, b: a // b, "%": lambda a, b: a % b,
}


def align(value, to):
    return (value + to - 1) // to * to if to > 1 else value


class Script:
    """Runs vmlinux.lds over the segments: gives each its address, and the symbols theirs."""

    def __init__(self, source, segments, lookup):
        self.source = re.sub(r"/\*.*?\*/", " ", re.sub(r"^#.*$", "", source, flags=re.M), flags=re.S)
        self.segments, self.lookup = segments, lookup
        self.dot = 0
        self.symbols, self.provided = {}, {}
        self.sections = {}  # each output section's address and size
        self.values = []  # numbers the script writes itself: address, size, value
        self.dropped = set()

    # Reading.

    def skip(self, at):
        while at < len(self.source) and self.source[at].isspace():
            at += 1
        return at

    def close(self, at):
        """The end of what the bracket at `at` opens: the place after its closing one."""
        pairs, depth = {"(": ")", "{": "}"}, 0
        opening = self.source[at]
        while at < len(self.source):
            if self.source[at] == '"':
                at = self.source.index('"', at + 1)
            elif self.source[at] == opening:
                depth += 1
            elif self.source[at] == pairs[opening]:
                depth -= 1
                if not depth:
                    return at + 1
            at += 1
        fail(f"the linker script has an open {opening}")

    def until(self, at, end):
        """The place of `end` at or after `at`, outside of brackets."""
        while self.source[at] != end:
            at = self.close(at) if self.source[at] in "({" else at + 1
            if at >= len(self.source):
                fail(f"the linker script has a statement without {end}")
        return at

    # Numbers.

    def evaluate(self, expression):
        tokens = [each for each in TOKEN.findall(expression) if not each.isspace()]
        value = self.ternary(tokens)
        if tokens:
            fail(f"not understood in the linker script: {expression.strip()}")
        return value

    def ternary(self, tokens):
        value = self.binary(tokens, 0)
        if tokens and tokens[0] == "?":
            tokens.pop(0)
            yes = self.ternary(tokens)
            if tokens.pop(0) != ":":
                fail("a ? without its : in the linker script")
            no = self.ternary(tokens)
            return yes if value else no
        return value

    def binary(self, tokens, level):
        if level == len(BINARY):
            return self.unary(tokens)
        value = self.binary(tokens, level + 1)
        while tokens and tokens[0] in BINARY[level]:
            operation = OPERATIONS[tokens.pop(0)]
            value = operation(value, self.binary(tokens, level + 1))
        return value

    def unary(self, tokens):
        token = tokens.pop(0)
        if token == "(":
            value = self.ternary(tokens)
            if tokens.pop(0) != ")":
                fail("an open ( in the linker script")
            return value
        if token in "-~!":
            value = self.unary(tokens)
            return {"-": -value, "~": ~value, "!": int(not value)}[token]
        if token[0].isdigit():
            scale = {"K": 1 << 10, "M": 1 << 20}.get(token[-1], 1)
            return int(token.rstrip("KM"), 0) * scale
        if token == ".":
            return self.dot
        if tokens and tokens[0] == "(":
            return self.function(token, tokens)
        return self.symbol(token)

    def function(self, name, tokens):
        tokens.pop(0)
        if name in ("ADDR", "SIZEOF", "LOADADDR", "DEFINED"):
            of = tokens.pop(0)
            values = []
        else:
            values = [self.ternary(tokens)]
            while tokens and tokens[0] == ",":
                tokens.pop(0)
                values.append(self.ternary(tokens))
        if not tokens or tokens.pop(0) != ")":
            fail(f"{name} is not understood in the linker script")
        if name in ("ADDR", "LOADADDR"):
            return self.sections[of][0] if of in self.sections else fail(f"{name}({of}) comes before {of}")
        if name == "SIZEOF":
            return self.sections.get(of, (0, 0))[1]
        if name == "DEFINED":
            return int(of in self.symbols or self.lookup(of) is not None)
        if name == "ALIGN":
            return align(self.dot, values[0]) if len(values) == 1 else align(*values)
        if name in ("MAX", "MIN", "ABSOLUTE"):
            return {"MAX": max, "MIN": min, "ABSOLUTE": lambda each: each}[name](*values)
        return fail(f"the linker script's {name}() is not known")

    def symbol(self, name):
        for known in (self.symbols, self.provided):
            if name in known:
                return known[name]
        value = self.lookup(name)
        if value is None:
            fail(f"the linker script names {name}, which nothing defines before")
        return value

    # Statements.

    def run(self):
        at, later = 0, []
        while (at := self.skip(at)) < len(self.source):
            word = re.compile(r"[A-Za-z_]\w*").match(self.source, at)
            if not word:
                if self.source[at] == ";":
                    at += 1
                    continue
                fail(f"not understood in the linker script: {self.source[at:at + 60]!r}")
            after = self.skip(word.end())
            if word.group() == "SECTIONS":
                end = self.close(after)
                self.all_sections(after + 1, end - 1)
                at = end
            elif word.group() == "PHDRS" or self.source[after] == "(":
                at = self.close(after)
            else:
                # It names a symbol of the kernel's, which has a place only afterwards.
                end = self.until(after, ";")
                later.append(self.source[at:end])
                at = end + 1
        for statement in later:
            self.assign(statement)

    def assign(self, statement, provided=False):
        found = re.fullmatch(r"\s*([\w.$]+)\s*([-+*/|&]|<<|>>)?=(?!=)(.*)", statement, re.S)
        if not found:
            fail(f"not understood in the linker script: {statement.strip()}")
        name, operation, expression = found.groups()
        value = self.evaluate(expression)
        if operation:
            value = OPERATIONS[operation](self.symbol(name) if name != "." else self.dot, value)
        if name == ".":
            if value < self.dot:
                fail(f"the linker script goes back from {self.dot:#x} to {value:#x}")
            self.dot = value
        else:
            (self.provided if provided else self.symbols)[name] = value

    def call(self, name, inside):
        """A statement that has the form of a call. False when it is none this knows."""
        if name in ("PROVIDE", "PROVIDE_HIDDEN"):
            self.assign(inside, provided=True)
        elif name == "HIDDEN":
            self.assign(inside)
        elif name == "ASSERT":
            condition, message = inside.rsplit(",", 1)
            if not self.evaluate(condition):
                fail(f"the linker script's check failed: {message.strip()}")
        else:
            return False
        return True

    def all_sections(self, at, end):
        while (at := self.skip(at)) < end:
            if self.source[at] == ";":
                at += 1
                continue
            word = re.compile(r"[^\s(){};:=+]+").match(self.source, at)
            if not word:
                fail(f"not understood in the linker script: {self.source[at:at + 60]!r}")
            after = self.skip(word.end())
            if self.source[after] == "(" and word.group() in ("PROVIDE", "PROVIDE_HIDDEN", "HIDDEN", "ASSERT"):
                closed = self.close(after)
                self.call(word.group(), self.source[after + 1 : closed - 1])
                at = closed
            elif self.source[after] in "=+-|&" and self.source[after] != ":":
                stop = self.until(after, ";")
                self.assign(self.source[at:stop])
                at = stop + 1
            else:
                colon = self.until(after, ":")
                opening = self.until_brace(colon + 1)
                closed = self.close(opening)
                self.section(word.group(), self.source[after:colon], self.source[colon + 1 : opening], opening + 1, closed - 1)
                # Which part of the file it goes to, and what fills its gaps.
                at = re.compile(r"(\s*(:\w+|>\w+|=\s*0?x?[0-9a-fA-F]+))*").match(self.source, closed).end()

    def until_brace(self, at):
        while self.source[at] != "{":
            at = self.close(at) if self.source[at] == "(" else at + 1
        return at

    def section(self, name, address, options, at, end):
        discard = name == "/DISCARD/" or (address.strip() and self.evaluate(address) == 0)
        if discard:
            self.contents(at, end, None)
            return
        if address.strip():
            self.dot = self.evaluate(address)
        aligned = re.search(r"(?<!SUB)\bALIGN(\(.*\))", options)
        if aligned:
            self.dot = align(self.dot, self.evaluate(aligned.group(1)))
        # A section begins where the strictest of what goes into it may.
        strictest = max((each.align for each in self.contents(at, end, "look")), default=1)
        self.dot = align(self.dot, strictest)
        start = self.dot
        self.sections[name] = (start, 0)
        self.contents(at, end, "place")
        self.sections[name] = (start, self.dot - start)

    def contents(self, at, end, action):
        """Goes through a section's contents: to place them, to look at them only, or to drop them."""
        seen = []
        while (at := self.skip(at)) < end:
            if self.source[at] == ";":
                at += 1
                continue
            word = re.compile(r"[^\s(){};=]+").match(self.source, at)
            name = word.group() if word else ""
            after = self.skip(word.end()) if word else at
            if name in ("CONSTRUCTORS",):
                at = after
            elif self.source[after] == "(" and name in ("BYTE", "SHORT", "LONG", "QUAD"):
                closed = self.close(after)
                if action == "place":
                    size = {"BYTE": 1, "SHORT": 2, "LONG": 4, "QUAD": 8}[name]
                    self.values.append((self.dot, size, self.evaluate(self.source[after + 1 : closed - 1])))
                    self.dot += size
                at = closed
            elif self.source[after] == "(" and name in ("PROVIDE", "PROVIDE_HIDDEN", "HIDDEN", "ASSERT"):
                closed = self.close(after)
                if action == "place":
                    self.call(name, self.source[after + 1 : closed - 1])
                at = closed
            elif self.source[after] == "(":
                closed = self.close(after)
                files, patterns = name, self.source[after + 1 : closed - 1]
                if name == "KEEP":
                    inner = patterns.strip()
                    files, patterns = inner.split("(", 1)
                    patterns = patterns[: patterns.rindex(")")]
                if files.strip() == "*":
                    seen += self.take(patterns, action)
                at = closed
            else:
                stop = self.until(after, ";")
                if action == "place":
                    self.assign(self.source[at:stop])
                at = stop + 1
        return seen

    def take(self, patterns, action):
        found, at = [], 0
        for each in re.finditer(r"(\w+)\s*\(((?:[^()]|\([^()]*\))*)\)|([^\s()]+)", patterns):
            how, inner, plain = each.groups()
            if how == "EXCLUDE_FILE":
                continue  # the files are one by now
            names = [plain] if plain else re.findall(r"[^\s()]+", re.sub(r"\bSORT\w*\b", " ", inner))
            if how and not how.startswith("SORT"):
                fail(f"the linker script's {how}() is not known")
            for name in names:
                rule = re.compile(fnmatch.translate(name))
                matching = [
                    segment for segment in self.segments
                    if segment.address is None and id(segment) not in self.dropped
                    and segment not in found and rule.match(segment.name)
                ]
                if how in ("SORT", "SORT_BY_NAME"):
                    matching.sort(key=lambda segment: segment.name)
                elif how == "SORT_BY_ALIGNMENT":
                    matching.sort(key=lambda segment: -segment.align)
                elif how:
                    fail(f"the linker script's {how}() is not known")
                found += matching
        for segment in found:
            if action == "place":
                self.dot = align(self.dot, segment.align)
                segment.address = self.dot
                self.dot += len(segment.data)
            elif action is None:
                self.dropped.add(id(segment))
        return found


# --- The link ---------------------------------------------------------------------------------


def lay_out(data, source):
    """Step 2: the object with the kernel's data in the script's order, and its symbols."""
    kernel = Object(data)
    by_name = {symbol.name: symbol for symbol in kernel.symbols if symbol.kind == KIND_DATA and not symbol.flags & LOCAL}

    def place(name):
        symbol = by_name.get(name)
        if symbol is None or symbol.flags & UNDEFINED:
            return None
        address = kernel.segments[symbol.index].address
        return None if address is None else address + symbol.offset

    script = Script(source, kernel.segments, place)
    script.run()
    orphans = [s.name for s in kernel.segments if s.address is None and id(s) not in script.dropped and s.data]
    if orphans:
        fail(f"{len(orphans)} sections have no rule in the linker script: {' '.join(sorted(orphans)[:40])}")

    image = bytearray(max(script.dot, max(address + size for address, size in script.sections.values())))
    for segment in kernel.segments:
        if segment.address is not None:
            image[segment.address : segment.address + len(segment.data)] = segment.data
    for address, size, value in script.values:
        image[address : address + size] = (value & (1 << 8 * size) - 1).to_bytes(size, "little")

    # Where each relocation is: in which old segment, and so at which address.
    starts = [segment.at for segment in kernel.segments]
    moved, used = [], set()
    for at, kind, index, addend in kernel.relocations:
        segment = kernel.segments[bisect.bisect_right(starts, at) - 1]
        if segment.address is None:
            continue
        used.add(index)
        moved.append((segment.address + at - segment.at, kind, index, addend))

    # The zeros at the end are no part of the module's file.
    end = max([len(image.rstrip(b"\0"))] + [at + 8 for at, *_ in moved])
    split = align(end, PAGE)
    image += bytes(align(max(len(image), split + PAGE), PAGE) - len(image))

    def located(address):
        return (0, address) if address < split else (1, address - split)

    for number, symbol in enumerate(kernel.symbols):
        if symbol.kind != KIND_DATA:
            continue
        if symbol.flags & UNDEFINED:
            address = script.symbols.get(symbol.name, script.provided.get(symbol.name))
            if address is None:
                continue
            symbol.flags &= ~(UNDEFINED | WEAK)
            symbol.size = 0
        else:
            if symbol.name in script.symbols and not symbol.flags & LOCAL:
                fail(f"both the kernel and the linker script define {symbol.name}")
            segment = kernel.segments[symbol.index]
            if segment.address is None:
                if number in used:
                    fail(f"{symbol.name} is used and was in {segment.name}, which the linker script drops")
                # Nothing uses it any more. An entry of the table cannot go: the others are numbered.
                symbol.index, symbol.offset, symbol.size = 0, 0, 0
                continue
            address = segment.address + symbol.offset
        symbol.index, symbol.offset = located(address)

    parts = [("data", image[:split], BASE), ("bss", image[split:], PAGE)]
    kernel.segments = []
    for name, content, alignment in parts:
        segment = Segment(bytes(content), 0)
        segment.name, segment.align, segment.address = f".{name}.kernel", alignment, 0 if name == "data" else split
        kernel.segments.append(segment)
    kernel.relocations = [(*located(at), kind, index, addend) for at, kind, index, addend in moved]
    addresses = sorted(
        (BASE + symbol.offset + (split if symbol.index else 0), symbol.name)
        for symbol in kernel.symbols if symbol.kind == KIND_DATA and not symbol.flags & UNDEFINED
    )
    return kernel, addresses, split


def globals_of(module):
    """The numbers a module gives out, by name: where wasm-ld put the symbols it was asked for."""
    reader, imported, numbers, given = Reader(module, 8), 0, [], {}
    while reader.at < len(module):
        kind, size = reader.byte(), reader.unsigned()
        end = reader.at + size
        if kind == 2:
            for _ in range(reader.unsigned()):
                reader.name(), reader.name()
                what = reader.byte()
                if what == 0:
                    reader.unsigned()
                elif what == 2:
                    limits = reader.byte()
                    reader.unsigned()
                    if limits & 1:
                        reader.unsigned()
                elif what == 3:
                    reader.byte(), reader.byte()
                    imported += 1
                else:
                    fail("the module imports a table or a tag, which the host does not give")
        elif kind == 6:
            for _ in range(reader.unsigned()):
                reader.byte(), reader.byte()
                if reader.byte() not in (0x41, 0x42):
                    fail("a global of the module does not begin as a number")
                numbers.append(reader.signed())
                reader.byte()
        elif kind == 7:
            for _ in range(reader.unsigned()):
                name, what, index = reader.name(), reader.byte(), reader.unsigned()
                if what == 3 and index >= imported:
                    given[name] = numbers[index - imported]
        reader.at = end
    return given


def run(*command):
    print("  " + " ".join(str(each) for each in command[:1]) + f" ... {command[-1]}", file=sys.stderr)
    done = subprocess.run([str(each) for each in command])
    if done.returncode:
        fail(f"{command[0]} failed")


def wrap_data(kernel, name):
    """Has whoever names the data `name` find `__wrap_<name>`, and `__real_<name>` be what the kernel's own is."""
    by_name = {symbol.name: symbol for symbol in kernel.symbols if symbol.kind == KIND_DATA and not symbol.flags & LOCAL}
    own, ours, real = by_name[name], by_name[f"__wrap_{name}"], by_name.get(f"__real_{name}")
    if (own.flags | ours.flags) & UNDEFINED:
        fail(f"{name} or what stands before it is not defined")
    if real is not None:
        real.index, real.offset, real.size = own.index, own.offset, own.size
        real.flags &= ~UNDEFINED
    own.index, own.offset, own.size = ours.index, ours.offset, ours.size


def main():
    options = argparse.ArgumentParser()
    options.add_argument("--out", type=pathlib.Path, required=True)
    options.add_argument("--llvm-suffix", default="")
    options = options.parse_args()
    out, linker = options.out, f"wasm-ld{options.llvm_suffix}"

    merged, laid, module = out / "vmlinux.merged.o", out / "vmlinux.o", out / "vmlinux64.wasm"
    run(linker, "-mwasm64", "-r", "--fatal-warnings", "--error-limit=0", "--whole-archive", out / "vmlinux.a",
        out / "init/version-timestamp.o", "-o", merged)
    kernel, addresses, split = lay_out(merged.read_bytes(), (out / "arch/hosted/kernel/vmlinux.lds").read_text())
    (out / "System.map").write_text("".join(f"{address:016x} D {name}\n" for address, name in addresses))

    # The functions of the kernel's own that ours stand before are named once, in the architecture's
    # Makefile. One whose option is off has no function of ours.
    makefile = pathlib.Path(__file__).resolve().parent.parent / "arch/hosted/Makefile"
    defined = {symbol.name for symbol in kernel.symbols if not symbol.flags & UNDEFINED}
    named = dict.fromkeys(re.findall(r"--wrap=(\w+)", makefile.read_text()))
    names = [name for name in named if f"__wrap_{name}" in defined]
    # The linker wraps functions alone. What is data is wrapped here.
    data = {symbol.name for symbol in kernel.symbols if symbol.kind == KIND_DATA and not symbol.flags & LOCAL}
    for name in names:
        if name in data:
            wrap_data(kernel, name)
    wraps = [f"--wrap={name}" for name in names if name not in data]

    laid.write_bytes(kernel.write())

    checked = ["_text", "_sdata", "__bss_start", "_end"]
    # The kernel asks for debug information of RCU's files whatever its configuration says.
    run(linker, "-mwasm64", "--fatal-warnings", "--error-limit=0", "--strip-debug", laid,
        "--no-entry", "--import-memory", "--shared-memory", f"--max-memory={1 << 32}", "--stack-first",
        "-z", f"stack-size={BASE}", f"--table-base={TABLE_BASE}", *wraps, *(f"--export={name}" for name in checked), "-o", module)
    given, expected = globals_of(module.read_bytes()), {name: address for address, name in addresses}
    for name in checked:
        if given.get(name) != expected[name]:
            fail(f"{name} is at {given.get(name)} in the module, and the linker script put it at {expected[name]}")

    run("wasm-opt", module, "-g", "--enable-threads", "--enable-bulk-memory", "--enable-mutable-globals", "--enable-sign-ext",
        "--enable-memory64", "--enable-reference-types", "--enable-multivalue", "--enable-nontrapping-float-to-int",
        "--memory64-lowering", "-o", out / "vmlinux.wasm")
    print(f"the kernel's data: {split >> 10} KiB, and {len(kernel.segments[1].data) >> 10} KiB of zeros", file=sys.stderr)


if __name__ == "__main__":
    main()
