# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
#
# The kernel is built as x86-64 code that the host process loads and calls. It never runs in
# an interrupt handler of the processor itself, so nothing below a stack pointer is safe from
# an interrupt the host process delivers: no red zone.

KBUILD_DEFCONFIG := hosted_defconfig

KBUILD_CFLAGS += -m64 -mno-red-zone -mcmodel=kernel -fno-pic
KBUILD_AFLAGS += -m64
KBUILD_LDFLAGS += -m elf_x86_64
