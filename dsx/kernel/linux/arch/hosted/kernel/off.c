// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/* Short ways that the kernel goes without: asm/off.h. */

#include <linux/cache.h>
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/printk.h>
#include <linux/string.h>

#include <asm/off.h>

unsigned long hosted_off __ro_after_init;

static const char *const names[] __initconst = { "room", "copy", "take", "unwrite", "write", "spin" };

static int __init off_ask(char *said)
{
	char *name;

	while ((name = strsep(&said, ","))) {
		int at = match_string(names, ARRAY_SIZE(names), name);

		if (at < 0)
			pr_warn("hosted_off: there is no '%s'\n", name);
		else
			hosted_off |= 1UL << at;
	}
	pr_info("hosted_off: the kernel goes without %#lx\n", hosted_off);
	return 1;
}
__setup("hosted_off=", off_ask);
