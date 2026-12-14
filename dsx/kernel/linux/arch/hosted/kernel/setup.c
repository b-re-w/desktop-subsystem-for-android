// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where the host process enters the kernel, and what the kernel learns from it first.
 */

#include <linux/init.h>
#include <linux/linkage.h>
#include <linux/mm.h>
#include <linux/sched.h>
#include <linux/start_kernel.h>
#include <linux/string.h>

#include <asm/host.h>
#include <asm/pgtable.h>
#include <asm/setup.h>

const struct hosted_host *hosted_host;

unsigned long hosted_memory_base;
unsigned long hosted_vmalloc_start;
unsigned long hosted_vmalloc_end;

unsigned long hosted_irq_enabled;
struct task_struct *hosted_current = &init_task;

pgd_t swapper_pg_dir[PTRS_PER_PGD] __page_aligned_bss;
unsigned long empty_zero_page[PAGE_SIZE / sizeof(unsigned long)] __page_aligned_bss;

/* The host process calls this once, on the stack it made for the first task. */
asmlinkage __visible void __init hosted_start(const struct hosted_host *host)
{
	hosted_host = host;
	hosted_memory_base = host->memory_base;
	hosted_vmalloc_start = host->vmalloc_start;
	hosted_vmalloc_end = host->vmalloc_end;

	strscpy(boot_command_line, host->command_line, COMMAND_LINE_SIZE);

	start_kernel();
}
