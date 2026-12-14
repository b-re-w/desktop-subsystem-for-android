# The Linux kernel as a host process

This folder holds what the project writes so that the real Linux kernel runs as one host
process: a new architecture, `arch/hosted/`, and the scripts that fetch the kernel's source
and build it. Everything above the architecture (the VFS, the network stack, the scheduler,
memory management, SELinux) is the kernel's own code, unchanged.

The kernel's source is not kept here. `build.sh` fetches the revision that `revision` names
into `.scratch/kernel-core/` and copies `arch/hosted/` into it.

## Status

The kernel links: `build.sh vmlinux` makes an ELF of the real kernel with this architecture,
from `tinyconfig`. It does not run yet. Nothing loads it, and the parts of the architecture
that are not written (starting and switching tasks, time, interrupts, an address space in the
host, user memory access) stop the kernel and name themselves through the host's `print`
(`hosted_not_yet`) instead of returning as if they had worked.

The kernel is position independent and begins at address 0. The host process chooses where
it goes and applies the relocations in `.rela.dyn`, then calls `hosted_start` with a table of
what it gives the kernel (`include/asm/host.h`).

What a guest's programs see of the kernel (the system call numbers, the layout of `struct stat`,
the signal frames and the rest of the user API) has to be x86-64's exactly, because those
programs are built for x86-64 Linux. The system call table and the headers under `include/uapi/asm/` are x86-64's
already. The other user API headers still come from the kernel's generic set, and several of
those differ from x86-64's; each is to be replaced before any program runs.

## Building

On Linux, with clang, lld, flex, bison and bc:

```sh
dsx/kernel/linux/build.sh config    # the configuration
dsx/kernel/linux/build.sh prepare   # the headers every file is compiled against
dsx/kernel/linux/build.sh vmlinux   # the kernel as an ELF file
```

`DSX_KERNEL_SRC` names an existing checkout to use instead of fetching, and `DSX_KERNEL_OUT`
the output folder.

## Licence

The files here that become part of the kernel are "GPL-2.0-only OR Apache-2.0", each with its
SPDX line: the kernel takes them under the GPL, and the rest of the project under Apache-2.0.
They are written for this project and are not copied from another architecture of the
kernel, whose files are GPL only.
