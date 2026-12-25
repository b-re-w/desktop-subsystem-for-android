# SPDX-License-Identifier: Apache-2.0
"""Links the kernel with LLVM's linker. The kernel's makefiles call this as their linker.

    link.py <the flags and files the makefiles give>

Of the flags, only the files and the output are taken: the others place the image for a boot
loader and for kernel collections. What of them the kernel itself relies on (segments by name,
their protection and the alignment of some sections) is said again here for LLVM's linker.

Read from the environment:

  DSX_XNU_LLVM        the folder with ld64.lld, llvm-nm and clang
  DSX_XNU_OBJECTS     more object files, between spaces
  DSX_XNU_MACOS       the version of macOS the kernel is of
  DSX_XNU_UNDEFINED   "list" to go on when a symbol that nothing defines is not in undefined.txt

The kernel's exported symbols list aliases (_vm_allocate is _vm_allocate_external), and some of the
kernel's own code calls a function by such a name. The makefiles give the list, and the names
that are asked for are made from it.

Apple does not publish every object the kernel is linked with, and a machine layer that is
being written lacks others. undefined.txt names the functions that nothing defines. Each gets a
body that says its name and ends the kernel. A name that is missing there is an error, so that
nothing goes undefined unseen; the names are written to <output>.undefined.txt.
"""

import os
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent

# What the linker itself defines.
MADE_BY_LINKER = ("section$", "segment$", "__mh_", "___dso_handle", "dyld_stub_binder")

PAGE_ALIGNED = [
    ("__TEXT", "__text"),
    ("__DATA", "__common"),
    ("__DATA", "__bss"),
    ("__DATA", "__percpu"),
    ("__HIB", "__bootPT"),
    ("__HIB", "__desc"),
    ("__HIB", "__data"),
    ("__HIB", "__const"),
    ("__HIB", "__bss"),
    ("__HIB", "__common"),
]

RENAMED_SECTIONS = [
    ("__DATA", "__const", "__DATA_CONST", "__const"),
    ("__KLD", "__const", "__KLDDATA", "__const"),
    ("__KLD", "__cstring", "__KLDDATA", "__cstring"),
    # The host has one range of the image that is run, and both of these were behind the data. The
    # first is what the kernel gives up once it started: its two pages stay now. The second has the
    # functions that copy and clear memory, in a segment that is data to the linker.
    ("__KLD", "__text", "__TEXT", "__kld_text"),
    ("__HIB", "__text", "__TEXT", "__hib_text"),
]

# The host has one range that is only read as well: __DATA_CONST, right behind the code. The two
# segments for whoever links extensions to the kernel lie behind the data. Nothing here links any, and
# the kernel gives both their memory back or never reads them. The linker takes no word for the other,
# __LINKEDIT, which macho_to_elf.py changes.
PROTECTIONS = [
    ("__PRELINK_TEXT", "r-x"),
    ("__DATA_CONST", "r--"),
    ("__KLDDATA", "rw-"),
    ("__LINKINFO", "rw-"),
]


def parse(arguments):
    objects, output, symbolsets, aliases = [], None, None, None
    rest = iter(arguments)
    for argument in rest:
        if argument == "-filelist":
            objects += pathlib.Path(next(rest)).read_text().split()
        elif argument == "-o":
            output = next(rest)
        elif argument == "-arch":
            next(rest)
        elif argument.startswith("-Wl,-sectcreate,__LINKINFO,__symbolsets,"):
            symbolsets = argument.rsplit(",", 1)[1]
        elif argument.startswith("-Wl,-alias_list,"):
            aliases = argument.rsplit(",", 1)[1]
        elif not argument.startswith("-") and argument.endswith(".o"):
            objects.append(argument)
    if not output or not symbolsets or not aliases:
        sys.exit("link.py: this is not a link of the kernel")
    return objects, output, symbolsets, aliases


def symbols(llvm, listed):
    """The names the objects define for each other, and those they ask for."""
    out = subprocess.run(
        [llvm / "llvm-nm", "--extern-only", "--format=posix", f"@{listed}"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    defined, wanted = set(), set()
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 2 or len(parts[1]) != 1:
            continue
        (wanted if parts[1] in "Uwv" else defined).add(parts[0])
    return defined, wanted


def stub(name):
    return f"""
	.globl	"{name}"
	.align	4, 0x90
"{name}":
	andq	$-16, %rsp
	leaq	1f(%rip), %rdi
	call	_hosted_not_yet
	ud2
1:	.asciz	"{name.removeprefix('_')}"
"""


def main():
    objects, output, symbolsets, aliases = parse(sys.argv[1:])
    objects += os.environ.get("DSX_XNU_OBJECTS", "").split()
    llvm = pathlib.Path(os.environ["DSX_XNU_LLVM"])
    macos = os.environ["DSX_XNU_MACOS"]

    listed = f"{output}.objects"
    pathlib.Path(listed).write_text("".join(f"{path}\n" for path in objects))
    defined, wanted = symbols(llvm, listed)
    # A line is what a name stands for, and the name.
    named = [line.split() for line in pathlib.Path(aliases).read_text().splitlines() if line]
    named = [
        (symbol, name) for symbol, name in named if name in wanted - defined and symbol in defined
    ]
    defined |= {name for _, name in named}
    undefined = sorted(
        name for name in wanted - defined if not name.startswith(MADE_BY_LINKER)
    )
    pathlib.Path(f"{output}.undefined.txt").write_text("".join(f"{n}\n" for n in undefined))
    known = {
        line
        for line in (HERE / "undefined.txt").read_text().splitlines()
        if line and not line.startswith("#")
    }
    new = [name for name in undefined if name not in known]
    if new:
        print(f"{len(new)} symbols that nothing defines are not in tools/undefined.txt:", file=sys.stderr)
        print("".join(f"  {name}\n" for name in new), end="", file=sys.stderr)
        if os.environ.get("DSX_XNU_UNDEFINED") != "list":
            sys.exit(1)

    stubs = pathlib.Path(f"{output}.stubs.s")
    stubs.write_text("	.text\n" + "".join(stub(name) for name in undefined))
    stubs_object = f"{output}.stubs.o"
    subprocess.run(
        [llvm / "clang", f"--target=x86_64-apple-macos{macos}", "-c", stubs, "-o", stubs_object],
        check=True,
    )
    empty = pathlib.Path(f"{output}.empty")
    empty.write_bytes(b"")

    command = [llvm / "ld64.lld", "-arch", "x86_64", "-platform_version", "macos", macos, macos]
    command += ["-execute", "-pie", "-e", "_hosted_start", "-pagezero_size", "0"]
    # Every address in the image is then a rebase of one kind, which macho_to_elf.py reads.
    command += ["-no_fixup_chains", "-no_exported_symbols"]
    for segment, section in PAGE_ALIGNED:
        command += ["-sectalign", segment, section, "0x1000"]
    for renamed in RENAMED_SECTIONS:
        command += ["-rename_section", *renamed]
    for symbol, name in named:
        command += ["-alias", symbol, name]
    for segment, protection in PROTECTIONS:
        command += ["-segprot", segment, protection, protection]
    command += ["-sectcreate", "__PRELINK_TEXT", "__text", empty]
    command += ["-sectcreate", "__PRELINK_INFO", "__info", empty]
    command += ["-sectcreate", "__LINKINFO", "__symbolsets", symbolsets]
    command += ["-map", f"{output}.map", "-filelist", listed, stubs_object, "-o", output]
    sys.exit(subprocess.run(command).returncode)


if __name__ == "__main__":
    main()
