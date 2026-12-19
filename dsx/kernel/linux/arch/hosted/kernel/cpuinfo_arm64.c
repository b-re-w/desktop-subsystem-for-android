// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * /proc/cpuinfo: the host's own ARM64 processor, in the form ARM64's Linux gives it. Each of the
 * kernel's processors is a thread of the host process, which may run on any of the host's cores,
 * so each entry names the processor the host gave the kernel (MIDR_EL1, processor_ids), the same
 * that a program reads itself.
 */

#include <linux/cpumask.h>
#include <linux/delay.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/seq_file.h>
#include <linux/types.h>

#include "cpu_arm64.h"

static void show_name(const char *name, void *to)
{
	seq_printf(to, " %s", name);
}

static int hosted_show_cpuinfo(struct seq_file *m, void *v)
{
	unsigned int cpu = (unsigned long)v - 1;
	unsigned long midr = hosted_id(HOSTED_MIDR);

	seq_printf(m, "processor\t: %u\n", cpu);
	seq_printf(m, "BogoMIPS\t: %lu.%02lu\n", loops_per_jiffy / (500000 / HZ),
		   (loops_per_jiffy / (5000 / HZ)) % 100);
	seq_puts(m, "Features\t:");
	hosted_show_hwcaps(show_name, m);
	seq_puts(m, "\n");
	seq_printf(m, "CPU implementer\t: 0x%02lx\n", (midr >> 24) & 0xff);
	seq_puts(m, "CPU architecture: 8\n");
	seq_printf(m, "CPU variant\t: 0x%lx\n", (midr >> 20) & 0xf);
	seq_printf(m, "CPU part\t: 0x%03lx\n", (midr >> 4) & 0xfff);
	seq_printf(m, "CPU revision\t: %lu\n\n", midr & 0xf);
	return 0;
}

/* Each online processor in turn; the position is its number, the value one more than it. */
static void *hosted_cpuinfo_start(struct seq_file *m, loff_t *pos)
{
	*pos = cpumask_next(*pos - 1, cpu_online_mask);
	return *pos < nr_cpu_ids ? (void *)(unsigned long)(*pos + 1) : NULL;
}

static void *hosted_cpuinfo_next(struct seq_file *m, void *v, loff_t *pos)
{
	(*pos)++;
	return hosted_cpuinfo_start(m, pos);
}

static void hosted_cpuinfo_stop(struct seq_file *m, void *v)
{
}

const struct seq_operations cpuinfo_op = {
	.start	= hosted_cpuinfo_start,
	.next	= hosted_cpuinfo_next,
	.stop	= hosted_cpuinfo_stop,
	.show	= hosted_show_cpuinfo,
};
