# The Linux kernel as a host process

This folder holds what the project writes so that the real Linux kernel runs as one host
process: a new architecture, `arch/hosted/`, and the scripts that fetch the kernel's source
and build it. Everything above the architecture (the VFS, the network stack, the scheduler,
memory management, SELinux) is the kernel's own code, unchanged.

The kernel's source is not kept here. `build.sh` fetches the revision that `revision` names
into `.scratch/kernel-core/` and copies `arch/hosted/` into it.

## Status

Not a kernel yet. The architecture is known to the kernel's configuration: `build.sh config`
makes a configuration for it. `build.sh prepare` and `build.sh vmlinux` do not pass yet; the
headers and the code they need are the next steps.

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
