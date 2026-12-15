# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
always-$(KBUILD_BUILTIN) := vmlinux.lds

obj-y := setup.o process.o switch.o time.o irq.o ptrace.o stacktrace.o \
	 guest.o signal.o syscall.o syscall_table.o
obj-$(CONFIG_TTY) += console.o
obj-$(CONFIG_SMP) += smp.o
obj-$(CONFIG_PROC_FS) += cpuinfo.o capflags.o
obj-$(CONFIG_HW_RANDOM) += hwrng.o

# The names /proc/cpuinfo gives the processor's features are x86's: its own script makes them
# from its own list, in the pinned kernel, as x86's build does. Both files take the list's
# numbers (NCAPINTS and the features) from that list.
x86 := $(srctree)/arch/x86
CFLAGS_cpuinfo.o := -include $(x86)/include/asm/cpufeatures.h
CFLAGS_capflags.o := -include $(x86)/include/asm/cpufeatures.h

quiet_cmd_mkcapflags = MKCAP   $@
      cmd_mkcapflags = $(CONFIG_SHELL) $(x86)/kernel/cpu/mkcapflags.sh $@ $^

$(obj)/capflags.c: $(x86)/include/asm/cpufeatures.h $(x86)/include/asm/vmxfeatures.h $(x86)/kernel/cpu/mkcapflags.sh FORCE
	$(call if_changed,mkcapflags)
targets += capflags.c
