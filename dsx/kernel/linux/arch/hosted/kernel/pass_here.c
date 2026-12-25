// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Calls that came to this kernel although the host's kernel holds what they are about, on a host
 * whose kernel carries out some calls itself (kernel/pass.c).
 *
 * The queues of a futex that is private to the process (FUTEX_PRIVATE_FLAG) are the host's, which
 * knows such a word by the process and its address. A thread's call on one still comes here when
 * something looks at the thread's calls (a debugger, the thread's own seccomp filters), when it
 * waits until a time on the clock of a time namespace, and when the host's kernel found no memory
 * behind an address the call names. This kernel then does what only it can, lets the filters judge,
 * turns the time into the host's and brings the memory, and has the thread make the call on the
 * host. The task sleeps meanwhile as in any call that waits, holding no processor, and a signal
 * takes the thread out of a wait.
 *
 * Every other futex is this kernel's own, queues and all. It is known by the memory behind the
 * word, as this kernel has it. The host's kernel would know it by where the page is at the time,
 * and this kernel moves a page between the process and itself, so a wake there could miss a thread
 * that went to sleep before the page moved.
 *
 * The host's coarse clocks go by the host's tick, which this kernel does not see: the thread reads
 * them on the host too. The host's own function for the time (asm/vdso/gettimeofday.h) makes a
 * system call where the host's counter cannot be read. It is to say the host's time whoever asks,
 * and the vDSO adds a time namespace's offset to what it says.
 */

#include <linux/futex.h>
#include <linux/ktime.h>
#include <linux/mm_types.h>
#include <linux/ptrace.h>
#include <linux/restart_block.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/time_namespace.h>
#include <linux/timekeeping.h>
#include <linux/uaccess.h>

#include <asm/host.h>
#include <asm/pass.h>
#include <asm/syscall.h>
#include <asm/unistd.h>

#include "../../../kernel/futex/futex.h"

/* The place of a call's argument that points at a time, and what stands for none. */
#define NO_TIME		6

/*
 * Whether the host's kernel takes `at` for an address of the program's. It fails with EFAULT for any
 * other before it looks for memory, so nothing that is brought makes the call go on: a call that
 * names one is over. ARM64's kernel refuses an address with a tag too, where the thread did not ask
 * for those, although there is memory behind it.
 */
static bool of_program(unsigned long at, unsigned long length)
{
	return access_ok((const void __user *)at, length);
}

/*
 * Brings the memory of the process from `at` on, `length` bytes, so that the host's kernel can use
 * it in the way `access` says for the thread. False when the process has none to use so.
 */
bool hosted_pass_bring(unsigned long at, unsigned long length, unsigned int access)
{
	unsigned long page = at & PAGE_MASK;

	if (!of_program(at, length))
		return false;
	for (;;) {
		if (!length || hosted_user_fault(max(at, page), access, false))
			return !length;
		if (at + length - page <= PAGE_SIZE)
			return true;
		page += PAGE_SIZE;
		cond_resched();
	}
}

/*
 * Brings what the host's kernel uses of a word of the newer calls, whose flags are `flags`: the word
 * where the call reads it (`read`), for otherwise its address is all that counts, and the number of
 * its node behind it, which the host writes where the program left that to it.
 */
static bool bring_word(unsigned long word, unsigned int flags, bool read)
{
	unsigned long node = word + sizeof(u32);
	u32 number;

	if (!(flags & FUTEX2_NUMA))
		return read ? hosted_pass_bring(word, sizeof(u32), HOSTED_ACCESS_READ) :
			      of_program(word, sizeof(u32));
	return hosted_pass_bring(word, 2 * sizeof(u32), HOSTED_ACCESS_READ) &&
	       !get_user(number, (const u32 __user *)node) &&
	       (number != (u32)FUTEX_NO_NODE ||
		hosted_pass_bring(node, sizeof(u32), HOSTED_ACCESS_WRITE));
}

/*
 * Brings the `count` entries at `list`, as futex_waitv has them, and their words, of which the call
 * reads the first `read`.
 */
static bool bring_list(const struct futex_waitv __user *list, unsigned int count, unsigned int read)
{
	unsigned int at;

	if (!hosted_pass_bring((unsigned long)list, count * sizeof(*list), HOSTED_ACCESS_READ))
		return false;
	for (at = 0; at < count; at++) {
		struct futex_waitv entry;

		if (copy_from_user(&entry, &list[at], sizeof(entry)) ||
		    !bring_word(entry.uaddr, entry.flags, at < read))
			return false;
	}
	return true;
}

/*
 * Brings the memory the thread's call `number` with `arg` uses, which the host's kernel did not
 * find. False when the process does not have it, or when an address the call names is none of the
 * program's: the call fails with EFAULT then. So it says true only when the call can go on, but for
 * what another thread takes away meanwhile. That the memory is there already says nothing: another
 * thread may have brought it since the host looked.
 */
static bool bring(unsigned long number, const unsigned long *arg)
{
	const unsigned long word = sizeof(u32);

	switch (number) {
	case __NR_futex:
		switch (arg[1] & FUTEX_CMD_MASK) {
		case FUTEX_WAKE_OP:
			return of_program(arg[0], word) &&
			       hosted_pass_bring(arg[4], word, HOSTED_ACCESS_WRITE);
		case FUTEX_CMP_REQUEUE:
			return of_program(arg[4], word) &&
			       hosted_pass_bring(arg[0], word, HOSTED_ACCESS_READ);
		case FUTEX_WAIT:
		case FUTEX_WAIT_BITSET:
			return hosted_pass_bring(arg[0], word, HOSTED_ACCESS_READ);
		}
		return false;
	case __NR_futex_wait:
		return bring_word(arg[0], arg[3], true);
	case __NR_futex_wake:
		return (arg[3] & FUTEX2_NUMA) && bring_word(arg[0], arg[3], false);
	case __NR_futex_waitv:
		return bring_list((const struct futex_waitv __user *)arg[0], arg[1], arg[1]);
	case __NR_futex_requeue:
		return bring_list((const struct futex_waitv __user *)arg[0], 2, 1);
	case __NR_getcpu:
		return (!arg[0] || hosted_pass_bring(arg[0], word, HOSTED_ACCESS_WRITE)) &&
		       (!arg[1] || hosted_pass_bring(arg[1], word, HOSTED_ACCESS_WRITE));
	case __NR_mincore:
		return hosted_pass_bring(arg[2], DIV_ROUND_UP(arg[1], PAGE_SIZE),
					 HOSTED_ACCESS_WRITE);
	}
	return false;
}

/* Has the thread make a call on the host that never waits. What it returned. */
static long once_on_host(unsigned long number, const unsigned long *arg)
{
	unsigned long thread = current->thread.guest;
	long result = hosted_host->device_start(thread, number, arg);

	if (result < 0)
		return result;
	/* Let go: the task waits for the thread to ask, holding no processor. */
	if (result)
		hosted_guest_away_interruptible();
	return hosted_host->device_called(thread);
}

/* The same, again once the memory is there when the host's kernel did not find it. */
static long on_host(unsigned long number, const unsigned long *arg)
{
	for (;;) {
		long result = once_on_host(number, arg);

		if (result != -EFAULT || !bring(number, arg))
			return result;
		if (signal_pending(current))
			return -ERESTARTNOINTR;
	}
}

/*
 * Has the thread wait on the host, until `until` on the host's clock when `place` says
 * where the call takes a time, and no longer than until one of the `count` words of `queued`, if
 * any, was woken in this kernel. What it returned: -EINTR when it was broken off for something.
 */
static long once_wait_on_host(unsigned long number, const unsigned long *arg, unsigned long place,
			      ktime_t until, struct futex_vector *queued, unsigned int count)
{
	unsigned long thread = current->thread.guest;
	struct timespec64 time = ktime_to_timespec64(until);
	unsigned long words[2] = { time.tv_sec, time.tv_nsec };
	long result = hosted_host->futex_start(thread, number, arg, place, words);

	if (result < 0)
		return result;
	if (result)
		hosted_guest_away_queued(queued, count);
	return hosted_host->device_called(thread);
}

/* The same until it is over, or -ERESTARTSYS when a signal broke it off. */
static long wait_on_host(unsigned long number, const unsigned long *arg, unsigned long place,
			 ktime_t until)
{
	for (;;) {
		long result = once_wait_on_host(number, arg, place, until, NULL, 0);

		if (result != -EINTR && (result != -EFAULT || !bring(number, arg)))
			return result;
		if (signal_pending(current))
			return -ERESTARTSYS;
		/* The host broke it off for something that is over: the wait goes on. */
	}
}

/* The program's time at `user`, as this kernel's other waits take it. */
static long time_of(const struct __kernel_timespec __user *user, ktime_t *time)
{
	struct timespec64 given;

	if (get_timespec64(&given, user))
		return -EFAULT;
	if (!timespec64_valid(&given))
		return -EINVAL;
	*time = timespec64_to_ktime(given);
	return 0;
}

static long wait_again(struct restart_block *restart);

/* The wait goes on until `until` on restart_syscall. What the call that was broken off returns. */
static long goes_on(u32 __user *word, u32 op, u32 value, ktime_t until, u32 bits)
{
	struct restart_block *restart = &current->restart_block;

	restart->futex.uaddr = word;
	restart->futex.val = value;
	restart->futex.flags = op;
	restart->futex.bitset = bits;
	restart->futex.time = until;
	return set_restart_fn(restart, wait_again);
}

/* The operation of a wait that ends after so long, as one that ends at a time. */
static u32 until_a_time(u32 op)
{
	return FUTEX_WAIT_BITSET | (op & FUTEX_PRIVATE_FLAG);
}

void hosted_pass_wait_broken(struct pt_regs *regs, unsigned long until)
{
	unsigned long arg[6];
	u32 op;

	syscall_get_arguments(current, regs, arg);
	op = arg[1];
	if ((op & FUTEX_CMD_MASK) == FUTEX_WAIT)
		goes_on((u32 __user *)arg[0], until_a_time(op), arg[2], until,
			FUTEX_BITSET_MATCH_ANY);
	else
		goes_on((u32 __user *)arg[0], op, arg[2], until, arg[5]);
}

/*
 * FUTEX_WAIT_BITSET until `until`. It goes on to that time when a signal without a handler broke
 * it off, and fails with EINTR under any handler.
 */
static long wait_until(u32 __user *word, u32 op, u32 value, ktime_t until, u32 bits)
{
	unsigned long arg[6] = { (unsigned long)word, op, value, 0, 0, bits };
	long result = wait_on_host(__NR_futex, arg, 3, until);

	return result == -ERESTARTSYS ? goes_on(word, op, value, until, bits) : result;
}

static long wait_again(struct restart_block *restart)
{
	restart->fn = do_no_restart_syscall;
	return wait_until(restart->futex.uaddr, restart->futex.flags, restart->futex.val,
			  restart->futex.time, restart->futex.bitset);
}

/*
 * futex(): false when the call is this kernel's own, as one on a futex that is not private or on a
 * PI futex is.
 */
static bool futex(const unsigned long *arg, long *result)
{
	u32 op = arg[1], bits = arg[5];
	ktime_t until;

	if (!(op & FUTEX_PRIVATE_FLAG))
		return false;
	switch (op & FUTEX_CMD_MASK) {
	case FUTEX_WAKE:
	case FUTEX_WAKE_BITSET:
	case FUTEX_WAKE_OP:
	case FUTEX_REQUEUE:
	case FUTEX_CMP_REQUEUE:
		*result = on_host(__NR_futex, arg);
		return true;
	case FUTEX_WAIT:
	case FUTEX_WAIT_BITSET:
		if (!arg[3]) {
			*result = wait_on_host(__NR_futex, arg, NO_TIME, 0);
			return true;
		}
		*result = time_of((const struct __kernel_timespec __user *)arg[3], &until);
		if (*result)
			return true;
		if ((op & FUTEX_CMD_MASK) == FUTEX_WAIT) {
			/* For so long: until then, so that one broken off ends no later. */
			if (op & FUTEX_CLOCK_REALTIME) {
				*result = -ENOSYS;
				return true;
			}
			until = ktime_add_safe(ktime_get(), until);
			op = until_a_time(op);
			bits = FUTEX_BITSET_MATCH_ANY;
		} else if (!(op & FUTEX_CLOCK_REALTIME)) {
			until = timens_ktime_to_host(CLOCK_MONOTONIC, until);
		}
		*result = wait_until((u32 __user *)arg[0], op, arg[2], until, bits);
		return true;
	}
	return false;
}

/*
 * The time a wait of the newer calls ends at, by the host's clock: `time` on the clock `clock`,
 * the arguments of the call. False when there is none.
 */
static bool end_of(unsigned long time, clockid_t clock, ktime_t *until, long *error)
{
	*error = 0;
	if (!time)
		return false;
	if (clock != CLOCK_MONOTONIC && clock != CLOCK_REALTIME)
		*error = -EINVAL;
	else
		*error = time_of((const struct __kernel_timespec __user *)time, until);
	if (!*error && clock == CLOCK_MONOTONIC)
		*until = timens_ktime_to_host(CLOCK_MONOTONIC, *until);
	return true;
}

/* futex_wait(), where the place of the time is 4. */
static bool futex_wait_one(const unsigned long *arg, long *result)
{
	ktime_t until = 0;
	bool timed;

	if (!(arg[3] & FUTEX2_PRIVATE))
		return false;
	timed = end_of(arg[4], arg[5], &until, result);
	if (!*result)
		*result = wait_on_host(__NR_futex_wait, arg, timed ? 4 : NO_TIME, until);
	return true;
}

/*
 * Waits on words of both kinds, `count` of them: the `shared` ones at `queued` in this kernel's
 * queues, and with the thread, which waits for all of them on the host, the private ones in the
 * host's. A wake in this kernel takes the thread out of its wait. The one woken, as its place among
 * those at `queued`, in `woken`, or -1 and what the call returned.
 */
static long wait_on_both(const unsigned long *arg, struct futex_vector *queued,
			 unsigned int shared, bool timed, ktime_t until, int *woken)
{
	for (;;) {
		long result;

		*woken = -1;
		result = futex_wait_multiple_setup(queued, shared, woken);
		if (result)
			return result;
		__set_current_state(TASK_RUNNING);
		result = once_wait_on_host(__NR_futex_waitv, arg, timed ? 3 : NO_TIME, until, queued,
					   shared);
		*woken = futex_unqueue_multiple(queued, shared);
		if (*woken >= 0)
			return 0;
		if (result != -EINTR && (result != -EFAULT || !bring(__NR_futex_waitv, arg)))
			return result;
		if (signal_pending(current))
			return -ERESTARTSYS;
	}
}

/*
 * futex_waitv(), whose words are private or not one by one. False when the call is this kernel's
 * own: none is private, or this kernel says what is wrong with it.
 */
static bool futex_wait_some(const unsigned long *arg, long *result)
{
	struct futex_waitv __user *list = (struct futex_waitv __user *)arg[0];
	unsigned int count = arg[1], shared = 0, at;
	struct futex_vector *words, *queued;
	ktime_t until = 0;
	int woken = -1;
	bool timed;

	if ((unsigned int)arg[2] || !list || !count || count > FUTEX_WAITV_MAX)
		return false;
	timed = end_of(arg[3], arg[4], &until, result);
	if (*result)
		return true;
	/* The words as the call has them, and behind them those that are not private. */
	words = kcalloc(count, 2 * sizeof(*words), GFP_KERNEL);
	if (!words) {
		*result = -ENOMEM;
		return true;
	}
	if (futex_parse_waitv(words, list, count, futex_wake_mark, NULL)) {
		kfree(words);
		return false;
	}
	queued = words + count;
	for (at = 0; at < count; at++)
		if (words[at].w.flags & FLAGS_SHARED)
			queued[shared++] = words[at];
	if (shared == count) {
		kfree(words);
		return false;
	}
	if (!shared)
		*result = wait_on_host(__NR_futex_waitv, arg, timed ? 3 : NO_TIME, until);
	else
		*result = wait_on_both(arg, queued, shared, timed, until, &woken);
	/* The place the woken word has in the call: past the private ones before it. */
	for (at = 0; woken >= 0; at++)
		if ((words[at].w.flags & FLAGS_SHARED) && !woken--)
			*result = at;
	kfree(words);
	return true;
}

/* futex_requeue(), whose two words are of one kind. */
static bool futex_requeue_words(const unsigned long *arg, long *result)
{
	struct futex_waitv __user *list = (struct futex_waitv __user *)arg[0];
	u32 first, second;

	if (get_user(first, &list[0].flags) || get_user(second, &list[1].flags) ||
	    first != second || !(first & FUTEX2_PRIVATE))
		return false;
	*result = on_host(__NR_futex_requeue, arg);
	return true;
}

/*
 * Whether the call was made from the host's pages of the process, where the program has nothing of
 * its own: by the host's function for the time.
 */
static bool from_host(struct pt_regs *regs)
{
	unsigned long from = current->mm->context.host_at;
	unsigned long length = hosted_host->host_pages << PAGE_SHIFT;

	return from && instruction_pointer(regs) - from - 1 < length;
}

/* clock_gettime(): false when this kernel's own is right. */
static bool gettime(struct pt_regs *regs, const unsigned long *arg, long *result)
{
	struct __kernel_timespec __user *user = (struct __kernel_timespec __user *)arg[1];
	struct timespec64 now;

	switch ((clockid_t)arg[0]) {
	case CLOCK_MONOTONIC:
		if (!from_host(regs))
			return false;
		ktime_get_ts64(&now);
		*result = put_timespec64(&now, user);
		return true;
	case CLOCK_REALTIME_COARSE:
	case CLOCK_MONOTONIC_COARSE:
		/* Where the host cannot write yet, this kernel does, which brings the page. */
		if (clear_user(user, sizeof(*user)) || on_host(__NR_clock_gettime, arg) ||
		    get_timespec64(&now, user))
			return false;
		*result = 0;
		if ((clockid_t)arg[0] == CLOCK_MONOTONIC_COARSE && !from_host(regs)) {
			timens_add_monotonic(&now);
			*result = put_timespec64(&now, user);
		}
		return true;
	}
	return false;
}

bool hosted_pass_here(struct pt_regs *regs, unsigned long number,
		      const unsigned long *arguments, long *result)
{
	if (!hosted_host->passes)
		return false;
	switch (number) {
	case __NR_futex:
		return futex(arguments, result);
	case __NR_futex_waitv:
		return futex_wait_some(arguments, result);
	case __NR_futex_wait:
		return futex_wait_one(arguments, result);
	case __NR_futex_wake:
		if (!(arguments[3] & FUTEX2_PRIVATE))
			return false;
		*result = on_host(number, arguments);
		return true;
	case __NR_futex_requeue:
		return futex_requeue_words(arguments, result);
	case __NR_getcpu:
	case __NR_mincore:
		/*
		 * Which processor the thread runs on and which pages are in memory are the host's to
		 * say: the call is here because it found no memory to say it in.
		 */
		*result = on_host(number, arguments);
		return true;
	case __NR_clock_gettime:
		return gettime(regs, arguments, result);
	}
	return false;
}
