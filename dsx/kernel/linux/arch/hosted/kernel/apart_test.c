// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Where the kernel has some of its memory, for a program that finds out whether its own code gets there
 * (dsx/kernel/linux/tests/apart.c), in a kernel made to be tested: /proc/hosted_apart has a line for each
 * place, a name and an address, and says last whether the words the kernel wrote there are as it wrote them.
 */

#include <linux/init.h>
#include <linux/mm.h>
#include <linux/proc_fs.h>
#include <linux/sched.h>
#include <linux/seq_file.h>
#include <linux/vmalloc.h>

#define WROTE	0x6b657074UL

static const unsigned long constant = WROTE;
static unsigned long data = WROTE;
static unsigned long *page, *mapped;

static int apart_show(struct seq_file *file, void *unused)
{
	unsigned long on_stack = WROTE;
	bool whole = READ_ONCE(constant) == WROTE && READ_ONCE(data) == WROTE &&
		     READ_ONCE(*page) == WROTE && READ_ONCE(*mapped) == WROTE;

	seq_printf(file, "code %lx\n", (unsigned long)apart_show);
	seq_printf(file, "constant %lx\n", (unsigned long)&constant);
	seq_printf(file, "data %lx\n", (unsigned long)&data);
	seq_printf(file, "page %lx\n", (unsigned long)page);
	seq_printf(file, "mapped %lx\n", (unsigned long)mapped);
	seq_printf(file, "stack %lx\n", (unsigned long)&on_stack);
	seq_printf(file, "task %lx\n", (unsigned long)&current->thread);
	seq_printf(file, "queue %lx\n", current->mm->context.queue);
	seq_puts(file, whole ? "whole\n" : "changed\n");
	return 0;
}

static int __init apart_init(void)
{
	page = (unsigned long *)__get_free_page(GFP_KERNEL);
	mapped = vmalloc(PAGE_SIZE);
	if (!page || !mapped)
		return -ENOMEM;
	*page = WROTE;
	*mapped = WROTE;
	return proc_create_single("hosted_apart", 0400, NULL, apart_show) ? 0 : -ENOMEM;
}
late_initcall(apart_init);
