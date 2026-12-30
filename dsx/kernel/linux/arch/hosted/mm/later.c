// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The short writes of one call to its program, which go there together (asm/later.h).
 *
 * The program finds them as its call returns, as it would without this. Nobody can rely on finding them
 * earlier: the calls that this is for wake nobody who is to look at what they wrote. Each write looks first
 * whether the program's page is there and may be written, so what the call hears of that is as before. A page
 * that another thread takes away between that and the end has the call fail, as it would have failed had the
 * page gone a moment earlier.
 */

#include <linux/cache.h>
#include <linux/errno.h>
#include <linux/init.h>
#include <linux/percpu.h>
#include <linux/preempt.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/string.h>
#include <linux/uaccess.h>

#include <asm/inside.h>
#include <asm/later.h>
#include <asm/processor.h>
#include <asm/unistd.h>

#include <uapi/linux/android/binder.h>

#ifdef CONFIG_HOSTED_TEST_SPENT
static DEFINE_PER_CPU(unsigned long, kept);
static DEFINE_PER_CPU(unsigned long, went);
#define COUNT(what)	raw_cpu_inc(what)

void hosted_later_say(void)
{
	unsigned long all = 0, together = 0;
	unsigned int cpu;

	for_each_possible_cpu(cpu) {
		all += READ_ONCE(per_cpu(kept, cpu));
		together += READ_ONCE(per_cpu(went, cpu));
	}
	pr_info("hosted_later: %lu short writes of calls went to their programs in %lu\n", all, together);
}
#else
#define COUNT(what)	do { } while (0)
#endif

static bool together __ro_after_init = true;

/* hosted_writes=apart has each write go to its program by itself, for whoever measures what this brings. */
static int __init writes_go(char *how)
{
	together = strcmp(how, "apart");
	return 1;
}
__setup("hosted_writes=", writes_go);

bool hosted_later_begins(struct hosted_later *later, long number, const unsigned long *arguments)
{
	if (!together)
		return false;
	switch (number) {
	case __NR_ioctl:
		if ((unsigned int)arguments[1] != BINDER_WRITE_READ)
			return false;
		break;
#ifdef __NR_epoll_wait
	case __NR_epoll_wait:
#endif
	case __NR_epoll_pwait:
#ifdef __NR_epoll_pwait2
	case __NR_epoll_pwait2:
#endif
		break;
	default:
		return false;
	}
	later->count = 0;
	later->lost = false;
	current->thread.later = later;
	return true;
}

long hosted_later_ends(struct hosted_later *later, long result)
{
	hosted_later_goes();
	current->thread.later = NULL;
	return later->lost && result >= 0 ? -EFAULT : result;
}

void hosted_later_goes(void)
{
	struct hosted_later *later = current->thread.later;
	unsigned int at;

	if (!later || !later->count)
		return;
	/* These are not kept once more. */
	current->thread.later = NULL;
	for (at = 0; at < later->count; at++) {
		struct hosted_later_piece *piece = &later->pieces[at];

		COUNT(went);
		if (raw_copy_to_user((void __user *)piece->at, piece->bytes, piece->length))
			later->lost = true;
	}
	later->count = 0;
	current->thread.later = later;
}

/* The piece that the bytes go on with or lie in. */
static struct hosted_later_piece *piece_of(struct hosted_later *later, unsigned long address, unsigned long count)
{
	unsigned int at;

	for (at = 0; at < later->count; at++) {
		struct hosted_later_piece *piece = &later->pieces[at];

		if (address >= piece->at && address - piece->at <= piece->length &&
		    address - piece->at + count <= HOSTED_LATER_BYTES)
			return piece;
	}
	return NULL;
}

bool hosted_later_may(unsigned long address, unsigned long count)
{
	struct hosted_later *later = current->thread.later;
	struct hosted_later_piece *piece;
	unsigned int at;

	if (!later || !in_task())
		return false;
	if (hosted_is_inside() || !count || count > HOSTED_LATER_BYTES || faulthandler_disabled()) {
		hosted_later_goes();
		return false;
	}
	piece = piece_of(later, address, count);
	for (at = 0; at < later->count; at++) {
		struct hosted_later_piece *other = &later->pieces[at];

		/* In part in another one: which of the two came last is to be seen in the program. */
		if (other != piece && address < other->at + other->length && other->at < address + count) {
			hosted_later_goes();
			return true;
		}
	}
	if (!piece && later->count == HOSTED_LATER_PIECES)
		hosted_later_goes();
	return true;
}

void hosted_later_keeps(unsigned long address, const void *bytes, unsigned long count)
{
	struct hosted_later *later = current->thread.later;
	struct hosted_later_piece *piece = piece_of(later, address, count);

	if (!piece) {
		piece = &later->pieces[later->count++];
		piece->at = address;
		piece->length = 0;
	}
	COUNT(kept);
	memcpy(piece->bytes + (address - piece->at), bytes, count);
	piece->length = max_t(unsigned int, piece->length, address - piece->at + count);
}
