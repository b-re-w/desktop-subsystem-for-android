// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's table where the kernel is WebAssembly.
 *
 * A module calls a function of the host by importing it, and one that is imported has a place in
 * the module's own table of functions, which is what a pointer to a function is. So the table is
 * made here, of one import for each of its calls, and the kernel uses it as any other host's.
 */

#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/linkage.h>

#include <asm/host.h>
#include <asm/host_wasm.h>
#include <asm/irqflags.h>

/* The guest's addresses: as many as a process of ARM64's Linux has, less the first 64 KiB. */
#define USER_START	0x10000UL
#define USER_END	(1UL << 48)

static struct hosted_boot boot;

/* The waiting interrupts of each processor. The host's Workers set them and wake the processor. */
static unsigned long pending[NR_CPUS];

HOSTED_EXPORT(hosted_boot) struct hosted_boot *hosted_boot(void)
{
	return &boot;
}

HOSTED_EXPORT(hosted_pending) unsigned long *hosted_pending(void)
{
	return pending;
}

/*
 * Nothing to run: the processor waits on its own word until somebody sets it and says so. It does
 * not sleep when an interrupt came before it got here.
 */
static void idle(void)
{
	__builtin_wasm_memory_atomic_wait64((long long *)hosted_irq_mine, 0, -1);
}

#define HOSTED_CALL(type, name, arguments, attributes)			\
	extern type host_##name arguments HOSTED_IMPORT(#name) attributes;
#include "host-calls.h"
#undef HOSTED_CALL

static struct hosted_host table = {
#define HOSTED_CALL(type, name, arguments, attributes) .name = host_##name,
#include "host-calls.h"
#undef HOSTED_CALL
};

const struct hosted_host *hosted_table(void)
{
	table.idle = idle;
	table.memory_base = 0;
	table.memory_size = boot.memory_size;
	table.first_files = boot.first_files;
	table.first_files_size = boot.first_files_size;
	table.command_line = boot.command_line;
	table.pending = pending;
	table.user_start = USER_START;
	table.user_end = USER_END;
	table.processors = 1;
	return &table;
}
