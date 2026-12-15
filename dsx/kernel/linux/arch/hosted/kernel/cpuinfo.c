// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * /proc/cpuinfo: the host's own processor. The kernel runs as a host program, so `cpuid` here
 * answers as the host processor answers any program, and that is what each processor's entry
 * says, in the form x86 Linux gives it.
 *
 * The names of the features are x86's own: the build makes them from the pinned kernel's
 * arch/x86 feature list with its own script, the way x86 does. Each of x86's words of
 * features is one register of one CPUID leaf; the words Linux fills itself, from what it
 * learns while it runs, have nothing to come from here and stay empty.
 */

#include <linux/cpumask.h>
#include <linux/init.h>
#include <linux/seq_file.h>
#include <linux/string.h>
#include <linux/types.h>

extern const char * const x86_cap_flags[NCAPINTS * 32];

enum { EAX, EBX, ECX, EDX };

static void hosted_cpuid(u32 leaf, u32 subleaf, u32 out[4])
{
	asm volatile("cpuid"
		     : "=a"(out[EAX]), "=b"(out[EBX]), "=c"(out[ECX]), "=d"(out[EDX])
		     : "a"(leaf), "c"(subleaf));
}

/* Where each of x86's words of features comes from. A leaf of 0 marks a word Linux fills. */
static const struct {
	u32 leaf;
	u32 subleaf;
	u8 reg;
} hosted_words[NCAPINTS] = {
	[0]  = { 0x00000001, 0, EDX },
	[1]  = { 0x80000001, 0, EDX },
	[2]  = { 0x80860001, 0, EDX },
	[4]  = { 0x00000001, 0, ECX },
	[5]  = { 0xc0000001, 0, EDX },
	[6]  = { 0x80000001, 0, ECX },
	[9]  = { 0x00000007, 0, EBX },
	[10] = { 0x0000000d, 1, EAX },
	[12] = { 0x00000007, 1, EAX },
	[13] = { 0x80000008, 0, EBX },
	[14] = { 0x00000006, 0, EAX },
	[15] = { 0x8000000a, 0, EDX },
	[16] = { 0x00000007, 0, ECX },
	[17] = { 0x80000007, 0, EBX },
	[18] = { 0x00000007, 0, EDX },
	[19] = { 0x8000001f, 0, EAX },
	[20] = { 0x80000021, 0, EAX },
};

/*
 * The highest leaf of the range a leaf is in, or 0 when the processor has no such range.
 * Asking past the highest leaf gives another leaf's answer, so a word is read only below it.
 */
static u32 hosted_highest(u32 leaf)
{
	u32 base = leaf & 0xffff0000, out[4];

	hosted_cpuid(base, 0, out);
	if (base && (out[EAX] & 0xffff0000) != base)
		return 0;
	return out[EAX];
}

static int hosted_show_cpuinfo(struct seq_file *m, void *v)
{
	unsigned int cpu = (unsigned long)v - 1, family, model, word, bit;
	u32 out[4], vendor[4] = { 0 };
	char name[49] = { 0 };

	hosted_cpuid(0, 0, out);
	vendor[0] = out[EBX];
	vendor[1] = out[EDX];
	vendor[2] = out[ECX];

	hosted_cpuid(1, 0, out);
	family = (out[EAX] >> 8) & 0xf;
	model = (out[EAX] >> 4) & 0xf;
	if (family == 0xf)
		family += (out[EAX] >> 20) & 0xff;
	if (family >= 6)
		model += ((out[EAX] >> 16) & 0xf) << 4;

	seq_printf(m, "processor\t: %u\n", cpu);
	seq_printf(m, "vendor_id\t: %s\n", (char *)vendor);
	seq_printf(m, "cpu family\t: %u\n", family);
	seq_printf(m, "model\t\t: %u\n", model);
	if (hosted_highest(0x80000004) >= 0x80000004) {
		for (word = 0; word < 3; word++)
			hosted_cpuid(0x80000002 + word, 0, (u32 *)name + 4 * word);
		seq_printf(m, "model name\t: %s\n", strim(name));
	}
	seq_printf(m, "stepping\t: %u\n", out[EAX] & 0xf);

	seq_puts(m, "flags\t\t:");
	for (word = 0; word < NCAPINTS; word++) {
		u32 leaf = hosted_words[word].leaf;

		if (!leaf || hosted_highest(leaf) < leaf)
			continue;
		hosted_cpuid(leaf, hosted_words[word].subleaf, out);
		for (bit = 0; bit < 32; bit++) {
			const char *flag = x86_cap_flags[word * 32 + bit];

			if (flag && (out[hosted_words[word].reg] & (1u << bit)))
				seq_printf(m, " %s", flag);
		}
	}
	seq_puts(m, "\n\n");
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
