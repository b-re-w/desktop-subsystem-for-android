// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The memory of the current task's program, used where it is: asm/direct.h.
 *
 * On ARM64 the kernel does not run in a compartment yet, and all of this is left to the way outside.
 * There the program's tables go into TTBR1_EL1, which leads to the same kind of window, and the bytes
 * are moved with ldtr and sttr, a word at a time and then a byte. Those have the program's rights in
 * EL1 however PSTATE.PAN is, so nothing is opened and nothing is to be closed: PAN stays set. A word is
 * changed with the exclusive load and store that have the program's rights (FEAT_LSUI), or where the
 * processor has none, with PAN off for ldaxr and stlxr alone. The exception level cannot be read in
 * EL0, so the word that says where the thread is has to say it. Each instruction is in a table of the
 * same kind, whose fixup sets PAN only where it runs in EL1.
 */

#include <linux/cache.h>
#include <linux/irqflags.h>
#include <linux/minmax.h>
#include <linux/sched.h>
#include <linux/sizes.h>

#include <asm/direct.h>
#include <asm/processor.h>

unsigned long hosted_inside_window __ro_after_init;
bool hosted_inside_smap __ro_after_init;

#ifdef CONFIG_HOSTED_X86_64

/* As many bytes as are done before the interrupts are looked at, as code outside does at each page. */
#define RUN	(64UL << 10)

/* The address in the window, or 0 when the way outside is to be taken. */
static unsigned long window(unsigned long address, unsigned long count)
{
	if (!hosted_is_inside() || !current->mm || !hosted_direct_has(address, count, TASK_SIZE_MAX))
		return 0;
	return hosted_inside_window + address;
}

unsigned long hosted_direct_bytes(unsigned long address, void *kernel, unsigned long count, int what)
{
	unsigned long at = window(address, count);
	unsigned long done = 0;

	if (!at)
		return 0;
	while (done < count) {
		unsigned long now = min(count - done, RUN);
		void *user = (void *)(at + done);
		unsigned long left;

		if (what == CLEAR_USER)
			left = hosted_direct_clear(user, now, hosted_inside_smap);
		else if (what == TO_USER)
			left = hosted_direct_copy(user, kernel + done, now, hosted_inside_smap);
		else
			left = hosted_direct_copy(kernel + done, user, now, hosted_inside_smap);
		done += now - left;
		if (left)
			break;
		/* What came meanwhile is heard of as they go on. */
		if (done < count && !irqs_disabled()) {
			local_irq_disable();
			local_irq_enable();
		}
	}
	return done;
}

bool hosted_direct_cmpxchg(unsigned long address, u32 *old, u32 new)
{
	unsigned long at = window(address, sizeof(u32));

	return at && hosted_direct_word((u32 *)at, old, new, hosted_inside_smap);
}

unsigned long hosted_user_fixup(unsigned long at)
{
	const struct hosted_direct_way *way;

	for (way = hosted_direct_ways; way < hosted_direct_ways_end; way++) {
		if (at >= (unsigned long)&way->begin + way->begin &&
		    at < (unsigned long)&way->end + way->end)
			return (unsigned long)&way->fixup + way->fixup;
	}
	return 0;
}

#else

unsigned long hosted_direct_bytes(unsigned long address, void *kernel, unsigned long count, int what)
{
	return 0;
}

bool hosted_direct_cmpxchg(unsigned long address, u32 *old, u32 new)
{
	return false;
}

unsigned long hosted_user_fixup(unsigned long at)
{
	return 0;
}

#endif
