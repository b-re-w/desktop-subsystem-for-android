# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
always-$(KBUILD_BUILTIN) := vmlinux.lds

obj-y := setup.o process.o switch.o interrupt.o time.o irq.o ptrace.o stacktrace.o \
	 guest.o signal.o syscall.o syscall_table.o pass.o device.o
obj-$(CONFIG_TTY) += console.o
obj-$(CONFIG_SMP) += smp.o
obj-$(CONFIG_PROC_FS) += cpuinfo.o capflags.o
obj-$(CONFIG_HW_RANDOM) += hwrng.o
obj-$(CONFIG_PERF_EVENTS) += callchain.o perf_regs.o
obj-$(CONFIG_HAVE_HW_BREAKPOINT) += hw_breakpoint.o
obj-$(CONFIG_UPROBES) += uprobes.o instructions.o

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

# Which parts an instruction has, x86's reader of them says. Its table is made from its own list
# by its own script, and it finds x86's headers where this architecture has none of that name.
CFLAGS_uprobes.o := -I$(x86)/include
CFLAGS_instructions.o := -I$(x86)/include -I$(obj)

quiet_cmd_inat_tables = GEN     $@
      cmd_inat_tables = $(AWK) -f $(x86)/tools/gen-insn-attr-x86.awk $(x86)/lib/x86-opcode-map.txt > $@

$(obj)/inat-tables.c: $(x86)/tools/gen-insn-attr-x86.awk $(x86)/lib/x86-opcode-map.txt FORCE
	$(call if_changed,inat_tables)
$(obj)/instructions.o: $(obj)/inat-tables.c
targets += inat-tables.c
