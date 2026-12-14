# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
always-$(KBUILD_BUILTIN) := vmlinux.lds

obj-y := setup.o process.o switch.o time.o irq.o ptrace.o guest.o signal.o syscall.o syscall_table.o
obj-$(CONFIG_TTY) += console.o
obj-$(CONFIG_SMP) += smp.o
