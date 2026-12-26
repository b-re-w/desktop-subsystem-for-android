// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The last lines of a boot, which the next one reads: a backend of the pstore file system, as a
 * phone has one in memory that a reset leaves as it is.
 *
 * Here the memory is a piece of the host's (struct hosted_last_lines) that the program which
 * started this kernel holds as well, so what is in it is there however the kernel's process
 * ends. While the guest runs, what its programs write to /dev/pmsg0 goes there as a ring, and
 * nothing else: the kernel's own messages are on the console, which that program keeps. Before
 * the start it puts the last boot's lines there, the console's and the programs'. They are
 * the files console-ramoops-0 and pmsg-ramoops-0, by the names a guest looks for, and their
 * memory goes back when they are removed.
 */
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/mm.h>
#include <linux/pstore.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <asm/host.h>

static_assert(sizeof(struct hosted_last_lines) == 64 << 10);

static struct hosted_last_lines *lines;
/* How many bytes the programs wrote since the start. */
static u64 written;

/* What the last boot left, each until its file has it. */
static struct {
	enum pstore_type_id type;
	char *text;
	size_t size;
} left[] = {
	{ .type = PSTORE_TYPE_CONSOLE },
	{ .type = PSTORE_TYPE_PMSG },
};

static ssize_t last_lines_read(struct pstore_record *record)
{
	unsigned int which;

	for (which = 0; which < ARRAY_SIZE(left); which++) {
		if (!left[which].text)
			continue;
		record->type = left[which].type;
		record->id = 0;
		/* The file's from now on, which frees it. */
		record->buf = left[which].text;
		left[which].text = NULL;
		return left[which].size;
	}
	return 0;
}

/* Only the programs' lines are taken, which come from their memory. */
static int last_lines_write(struct pstore_record *record)
{
	return -EINVAL;
}

/* Called for one write at a time. */
static int last_lines_write_user(struct pstore_record *record, const char __user *text)
{
	char piece[256];
	size_t size = record->size;

	while (size) {
		size_t at = written % sizeof(lines->text);
		size_t now = min3(size, sizeof(piece), sizeof(lines->text) - at);

		if (copy_from_user(piece, text, now))
			return -EFAULT;
		memcpy(lines->text + at, piece, now);
		written += now;
		/* Whoever reads how far the ring is finds that much there. */
		smp_store_release(&lines->written, written);
		text += now;
		size -= now;
		cond_resched();
	}
	return 0;
}

/* The file is all there is of a record. */
static int last_lines_erase(struct pstore_record *record)
{
	return 0;
}

static struct pstore_info last_lines = {
	.owner		= THIS_MODULE,
	/* The guest's programs name the files by this one. */
	.name		= "ramoops",
	.flags		= PSTORE_FLAGS_PMSG,
	.read		= last_lines_read,
	.write		= last_lines_write,
	.write_user	= last_lines_write_user,
	.erase		= last_lines_erase,
};

static int __init last_lines_init(void)
{
	const char *from;

	lines = (struct hosted_last_lines *)hosted_host->last_lines;
	if (!lines)
		return 0;
	left[0].size = min_t(size_t, lines->console, sizeof(lines->text));
	left[1].size = min_t(size_t, lines->programs, sizeof(lines->text) - left[0].size);
	from = lines->text;
	for (unsigned int which = 0; which < ARRAY_SIZE(left); which++) {
		if (left[which].size)
			left[which].text = kvmemdup(from, left[which].size, GFP_KERNEL);
		from += left[which].size;
	}
	/* The ring begins: what was there is this kernel's now. */
	smp_store_release(&lines->written, 0);
	return pstore_register(&last_lines);
}
device_initcall(last_lines_init);
