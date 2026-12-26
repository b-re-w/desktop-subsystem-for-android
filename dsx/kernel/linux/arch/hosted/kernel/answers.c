// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the kernel answered a program that it should not have, for a kernel that is made to be measured:
 * copies of a program's memory that failed though the memory is there, and the errors that Android's
 * programs log, which say what became of that. Programs often end at such an answer without a word that
 * outlives them.
 */

#include <linux/atomic.h>
#include <linux/mm.h>
#include <linux/printk.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include <linux/uio.h>

#include <asm/answers.h>
#include <asm/host.h>
#include <asm/syscall.h>
#include <asm/tlbflush.h>
#include <asm/unistd.h>

/* As many lines of either kind as one start of the kernel says: the log is the user's disk. */
#define LINES	2000

static atomic_t copies_said, errors_said;

static bool may_say(atomic_t *said)
{
	return atomic_read(said) < LINES && atomic_inc_return(said) <= LINES;
}

void hosted_say_short(unsigned long address, unsigned long left, unsigned long count, bool write,
		      const struct hosted_copy_way *way)
{
	struct mm_struct *mm = current->mm;
	struct vm_area_struct *vma;
	unsigned long flags = 0;

	/* Who may not wait asks again in another way, and who is killed hears no answer. */
	if (!mm || faulthandler_disabled() || fatal_signal_pending(current))
		return;
	mmap_read_lock(mm);
	vma = vma_lookup(mm, address);
	if (vma)
		flags = vma->vm_flags;
	mmap_read_unlock(mm);
	/* The program named memory that it does not have, or may not use so. */
	if (!(flags & (write ? VM_WRITE : VM_READ)) || !may_say(&copies_said))
		return;
	pr_warn("hosted_answers: %s[%d] of %d, call %d: %lu of %lu bytes were not %s at %lx (flags %lx): fault %d,%s%s%s%s%s%s began %s with %lu bytes\n",
		current->comm, task_pid_nr(current), task_tgid_nr(current),
		syscall_get_nr(current, &current->thread.regs), left, count,
		write ? "written" : "read", address, flags, way->error,
		way->elsewhere ? " elsewhere," : "", way->refused ? " refused," : "",
		way->lost ? " lost," : "", hosted_page_none(mm, address) ? " no page," : "",
		hosted_page_unused(mm, address) ? " unused," : "",
		hosted_page_attached(mm, address,
				     write ? HOSTED_ACCESS_WRITE : HOSTED_ACCESS_READ) ? " attached," : "",
		way->inside ? "inside" : "outside", way->direct);
}

/*
 * A line of Android's log goes to its daemon in one call, in four parts: which log, which thread and
 * when, then how important it is, then the tag, then the text. 6 is an error and 7 the end of the program.
 */
#define PARTS		4
#define HEADER_LENGTH	11
#define LOGS_ERROR	6
#define TAG_MOST	48
#define TEXT_MOST	480

static bool take_text(char *to, const struct iovec *from, unsigned long most)
{
	long length = strncpy_from_user(to, from->iov_base, min(from->iov_len, most - 1));

	if (length < 0)
		return false;
	to[length] = 0;
	strreplace(to, '\n', '|');
	return true;
}

void hosted_say_logged(long number, const unsigned long *arguments)
{
	struct iovec parts[PARTS];
	char tag[TAG_MOST], *text;
	u8 important;

	if (number != __NR_writev || arguments[2] != PARTS ||
	    copy_from_user(parts, (const void __user *)arguments[1], sizeof(parts)) ||
	    parts[0].iov_len != HEADER_LENGTH || parts[1].iov_len != sizeof(important) ||
	    get_user(important, (const u8 __user *)parts[1].iov_base) ||
	    important < LOGS_ERROR || !may_say(&errors_said))
		return;
	text = kmalloc(TEXT_MOST, GFP_KERNEL);
	if (!text)
		return;
	if (take_text(tag, &parts[2], sizeof(tag)) && take_text(text, &parts[3], TEXT_MOST))
		pr_info("hosted_answers: %s[%d] of %d logs %s: %s\n", current->comm,
			task_pid_nr(current), task_tgid_nr(current), tag, text);
	kfree(text);
}
