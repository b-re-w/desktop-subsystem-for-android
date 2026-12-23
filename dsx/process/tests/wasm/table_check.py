#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Puts the page table's check before every memory access of code that elfconv translated.

elfconv's code gets the guest's memory as its first argument and adds the guest's address to it.
This rewrites that addition, in LLVM's text form, into a lookup: the address's page is compared
with one entry of a small table, and table.c fills the entry when it does not match.

The accesses are few in this form: each kind of load and store is one function, which the compiler
then puts into the translated code wherever the program has such an access.

It prints how many accesses it rewrote. It fails when it recognised none, or did not recognise a use
of the memory, so a new elfconv cannot turn this into a measurement of less than every access.

    table_check.py in.ll out.ll
"""
import re
import sys

LOOKUP = """
@dsx_table = external global [1024 x { i64, i32, i32 }], align 16
declare void @dsx_table_miss(i64)

; The translated code has paths that no run takes on which an address has no value: elfconv enters a
; function at its jump targets in one place, where some registers are not known. A load there does no
; harm, but a branch on such an address lets the compiler drop the path, and with it every jump
; target. `freeze` gives the address some value.
define internal ptr @dsx_lookup(ptr %memory, i64 %given) alwaysinline {
  %address = freeze i64 %given
  %page = lshr i64 %address, 12
  %slot = and i64 %page, 1023
  %entry = getelementptr inbounds [1024 x { i64, i32, i32 }], ptr @dsx_table, i64 0, i64 %slot
  %held = load i64, ptr %entry, align 16
  %hit = icmp eq i64 %held, %page
  br i1 %hit, label %found, label %miss, !prof !{!"branch_weights", i32 2000, i32 1}
miss:
  call void @dsx_table_miss(i64 %address)
  br label %found
found:
  %where = getelementptr inbounds { i64, i32, i32 }, ptr %entry, i64 0, i32 1
  %offset = load i32, ptr %where, align 8
  %wide = zext i32 %offset to i64
  %low = and i64 %address, 4095
  %at = or i64 %wide, %low
  %result = getelementptr i8, ptr %memory, i64 %at
  ret ptr %result
}
"""

FUNCTION = re.compile(r'^define .*?@("[^"]+"|[\w.$]+)\(ptr [^%,)]*(%[\w.]+)')
ADDITION = re.compile(r"= getelementptr (?:inbounds )?i8, ptr (%[\w.]+), i(32|64) (%[\w.]+|-?\d+)(.*)$")


def rewrite(lines):
    out, memory, rewritten, missed = [], None, 0, []
    extra = 0
    for line in lines:
        header = FUNCTION.match(line)
        if line.startswith("define "):
            memory = header.group(2) if header else None
        elif line.startswith("}"):
            memory = None
        elif memory and re.search(re.escape(memory) + r"(?![\w.])", line):
            found = ADDITION.search(line)
            if found and found.group(1) == memory:
                address, tail = found.group(3), found.group(4)
                if found.group(2) == "32":
                    name = f"%dsx_wide_{extra}"
                    extra += 1
                    out.append(f"  {name} = zext i32 {address} to i64\n")
                    address = name
                start = line[: found.start()]
                line = f"{start}= call ptr @dsx_lookup(ptr {memory}, i64 {address}){tail}\n"
                rewritten += 1
            elif " call " not in line and "invoke " not in line:
                missed.append(line.strip())
        out.append(line)
    out.append(LOOKUP)
    return out, rewritten, missed


def main():
    source, target = sys.argv[1:]
    with open(source, encoding="utf-8", newline="\n") as file:
        out, rewritten, missed = rewrite(file)
    with open(target, "w", encoding="utf-8", newline="\n") as file:
        file.writelines(out)
    print(f"accesses checked: {rewritten}, uses of the memory not recognised: {len(missed)}")
    for line in missed[:20]:
        print("  " + line)
    if missed:
        sys.exit("some uses of the memory have another form than this expects")
    if not rewritten:
        sys.exit("no access was found: the translated code has another form than this expects")


if __name__ == "__main__":
    main()
