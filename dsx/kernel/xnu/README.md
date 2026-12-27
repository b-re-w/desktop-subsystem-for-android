# XNU as a host process

This folder holds what the project writes so that the real XNU, the kernel of macOS, runs as
one host process: the machine layer for a host program, the changes to XNU's own files that
join it, and the build. The kernel above the machine layer (Mach, BSD, IOKit, the scheduler,
the VM and the VFS) is Apple's published source.

The source is not kept here. `build.sh` fetches the revision that `revision` names into
`.scratch/xnu/`, applies `patches/` and copies `osfmk/hosted/` into it. `revision` is the one
place that names what is fetched. It is macOS 26.5's kernel; the source of macOS 27's is not
public yet.

## Status

The kernel compiles and links for x86-64, starts on its own path and prints its version line, on
Windows and on Linux. What follows is written and has not run yet: the physical map of the kernel's
own memory, its time and timers, its interrupts, every processor the host has, and free memory going
back to the host, the memory of programs, in their own processes, and copies from and to it, and the
start of the BSD side with a first program as the root. The kernel is to start its scheduler, IOKit and the BSD side, go to
load that program (`--first-files`), stop where the program's own code would run, say so and end with
code 64. Without a first program it panics where it would start the BSD side.

A program's page takes none of the kernel's memory. A piece of 64 KiB whose pages are all free or in
programs' processes is closed: the host has its memory, and its free pages are for programs. When a
program needs a page and no closed piece has one, a piece comes closed, without memory. The kernel gets
the free pages of a closed piece only when nothing else is left. All this is where the host sets memory
aside before it is used, which is Windows.

Before the BSD side it prints what it has of the host's memory, that new pages of programs and pages that
became programs' take none of the kernel's memory, that its first thread ran on each
processor, how long a wait of 10 ms took, that a loop that calls nothing was left for another thread,
and that a program's memory was written and read. "DSG kernel test" in
`.github/workflows/` builds it on Linux and starts it on Windows and on Linux with DSG's own program
(`subsystems/dsg/host/kernel`).

Not written: a program's own code and its system calls, and ARM64. Until a program runs, no process
has a page of its own, so the ways that move pages between a process and the kernel do not run.

## Contents

- `revision`: the sources and tools, each at a commit.
- `build.sh`: `fetch`, `headers` and `kernel`. The kernel's own makefiles do the build; the
  script gives them Linux tools in place of Xcode's.
- `patches/`: changes to XNU's files, one topic each. They stay under XNU's licence, the Apple
  Public Source License 2.0. What they change is inside `#if CONFIG_HOSTED`, except what
  building outside macOS needs.
- `osfmk/hosted/`: the machine layer's own files (Apache-2.0): the entry, the start, the console,
  interrupts, the time, processors, what the host shows of the kernel's memory, what it has back of
  it, the pages that are in programs' processes, the cryptography's table, the platform and the answers about signatures.
- `crypto/`: the cryptography the kernel calls (see "Cryptography").
- `threads/`: what makes the kernel's side of the threads of programs, two files of Apple's
  libpthread that are fetched as the kernel is (APSL 2.0), a part of the kernel. A Mac's boot loader
  brings it as an extension.
- `tools/`: the linker's front (`link.py`), the step from Mach-O to the image the host loads
  (`macho_to_elf.py`) and small stand-ins for macOS's tools.
- `tests/`: a test of `macho_to_elf.py`, one of `crypto/` against other implementations, and a first
  program for the kernel (`first_program.py`).

## How the machine layer differs from a PC's

- **The processor's data.** On a PC the GS register leads to it. The host and the guest's
  programs use that register themselves, so here each kernel stack holds the pointer, at a
  place the stack pointer gives (`CPU_DATA()` in `osfmk/i386/cpu_data.h`).
- **Memory.** The host puts the kernel where it likes, and the kernel learns its addresses when it
  starts. Its page tables are a PC's, in its own memory, and the only record of what is where. No
  processor walks them in the host process: where a PC's kernel flushes a TLB, and where it has
  entered a page, the host is made to show what the tables say (`hosted_views_follow()`). Physical
  memory as a whole is where the host gave it, so what is reached through it needs no view.
- **Interrupts.** The host sets a bit in memory, stops a processor's thread that runs the kernel's
  own code, and has it go on at `hosted_interrupt_entry`, as it does for every guest's kernel. The
  interrupt flag is at the end of the stack that runs, where the host reads it, and the image says in
  a note where that is. A thread may go on at another processor after any instruction, so the
  thread, the preemption level and the processor's number are there too.
- **Faults of the kernel's own code.** Where the kernel touches pageable memory of its own that is not
  there, the host has the processor go on at `hosted_fault_entry`, as at an interrupt, and what
  follows is a PC's page fault. With interrupts off it ends the kernel, as a PC's kernel panics.
- **Time.** It is counted in nanoseconds since the start, from the processor's counter while the
  host vouches for it and from the host's clock otherwise. What reads the counter itself on a PC
  gets nanoseconds too. A processor's timer is one of the host's.
- **Processors.** Each is a thread of the host's. The kernel sees them as the cores of one package.
  One with nothing to run, and one that has waited long for a lock, waits in the host.
- **Text is not written.** A `static_if` asks its key, where a PC's kernel rewrites its code.
- **The platform.** On a Mac an extension that knows the machine gives IOKit its platform. Here it
  is `osfmk/hosted/hosted_platform.cpp`: the time of day is the host's clock, and a halt or a restart
  ends the host process with the code every guest's kernel has. There is no store of settings and no
  identifier of the machine, and what asks for one is told that there is none.
- **Signatures.** The kernel asks two of Apple's extensions, which are not published, what is signed
  and which entitlements a process has. Nothing here checks a signature, so
  `osfmk/hosted/hosted_signatures.c` answers that no process has an entitlement and that no program
  is in a trust cache.
- **The processor is the host's.** The kernel describes it from `CPUID` alone and reads no model
  specific register, and what it writes to one goes nowhere.

## Cryptography

XNU calls Apple's corecrypto. Its repository carries a part of it, 89 files in three folders
(`EXTERNAL_HEADERS/corecrypto`, `osfmk/corecrypto` and `osfmk/arm64/corecrypto`), and the rest is
a kernel extension that Apple does not publish. Every file of that part is under Apple's Internal
Use License, which does not allow it to be handed on. So `build.sh` deletes those folders from the
fetched source, and stops when a file of them is found.

`crypto/` is in its place:

- `include/corecrypto/`: headers with the names XNU includes. They were written from the code of XNU
  that calls them and declare what it calls.
- `*.c`: a thin layer that offers that interface with two libraries, fetched at pinned commits:
  BearSSL (MIT) for AES, DES, digests, HMAC, HMAC_DRBG and RSA, and Monocypher (BSD-2-Clause or
  CC0) for ChaCha20-Poly1305. Only their code for general registers is used.
- `osfmk/hosted/hosted_crypto.c`: the table that the kernel extension would register, and the
  random generator, whose seed is the host's random numbers.

An entry of the table that no file of XNU calls is not implemented: it stops the kernel and says
its name. NFS with Kerberos needs ciphertext stealing, which neither library has, so the NFS
server is left out. The licences of the kernel, of both libraries and of the headers of minidarwin
(MIT) are put beside the kernel
(`out/licences`), and go wherever it goes.

## A compiler that knows types

XNU keeps types apart in its heap with three builtins that only Apple's clang has. The build
stops when the clang lacks them. `DSX_XNU_TYPES_NOT_KEPT_APART=1` builds without the protection,
for bringing the kernel up, and such a kernel says so when it starts. It must not run a guest's
programs. The real answer is a clang with the builtins.
