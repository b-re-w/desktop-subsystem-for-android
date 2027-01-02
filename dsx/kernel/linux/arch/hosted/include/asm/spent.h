/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SPENT_H
#define _ASM_HOSTED_SPENT_H

/*
 * Where the time of the guest's requests goes inside the kernel, for a kernel made to be measured
 * (CONFIG_HOSTED_TEST_SPENT, kernel/spent.c). The host sees how long a request took. Only the kernel
 * knows for how much of that the task ran, waited for a processor or slept, and what it asked the
 * host for. In every other kernel each of these is nothing.
 */

#include <linux/mm_types.h>
#include <linux/types.h>

/* What the kernel asks the host for on behalf of a request. */
enum hosted_spent_what {
	/* Bytes of a process's own memory, by how many at once: 8, 256, less than a page, or more. */
	HOSTED_SPENT_READ_WORD,
	HOSTED_SPENT_READ_SHORT,
	HOSTED_SPENT_READ_PART,
	HOSTED_SPENT_READ_PAGES,
	HOSTED_SPENT_WROTE_WORD,
	HOSTED_SPENT_WROTE_SHORT,
	HOSTED_SPENT_WROTE_PART,
	HOSTED_SPENT_WROTE_PAGES,
	/* A page copied in a process's memory, or moved there out of the kernel's, or brought here. */
	HOSTED_SPENT_COPIED,
	HOSTED_SPENT_HOMED,
	HOSTED_SPENT_BROUGHT,
	/* A process was waited for until none of its threads reaches what was taken away. */
	HOSTED_SPENT_SETTLED,
	HOSTED_SPENT_WHATS,
};

#ifdef CONFIG_HOSTED_TEST_SPENT
/* The code of a call, HOSTED_SPENT_MEMORY or another request left its compartment at `at` in the middle. */
void hosted_spent_left(long number, unsigned long at);
/* The place that one is told by, of code at `at` with its stack at `sp`: who asked for a lock, for a lock's. */
unsigned long hosted_spent_place(unsigned long at, unsigned long sp);
#else
static inline void hosted_spent_left(long number, unsigned long at)
{
}

static inline unsigned long hosted_spent_place(unsigned long at, unsigned long sp)
{
	return at;
}
#endif

/* What a child does from its maker's call on, one after the other (kernel/steps_test.c). */
enum hosted_step {
	/* Its maker's call, until the child's own thread of the kernel runs. */
	HOSTED_STEP_COPIED,
	/* The host has a process for it, whoever made that, and until its code runs there. */
	HOSTED_STEP_HOST,
	HOSTED_STEP_BEGINS,
	/* Its code, with all that this has the kernel do, until it runs another program or ends. */
	HOSTED_STEP_CODE,
	/* execve(): the file is open; there is an address space with the arguments; the host's process is that one's. */
	HOSTED_STEP_FILE,
	HOSTED_STEP_ARGUMENTS,
	HOSTED_STEP_PASSED,
	/* What was mapped goes, and what the host's thread was. The program is mapped. */
	HOSTED_STEP_OLD,
	HOSTED_STEP_THREAD,
	HOSTED_STEP_MAPPED,
	/* As the three from HOSTED_STEP_HOST on, of the new program. */
	HOSTED_STEP_NEW_HOST,
	HOSTED_STEP_NEW_BEGINS,
	HOSTED_STEP_NEW_CODE,
	/* Its end: the memory, then files and all else, the host's thread and the process. */
	HOSTED_STEP_MEMORY,
	HOSTED_STEP_FILES,
	HOSTED_STEP_CLOSED,
	HOSTED_STEP_SPACE,
	/* Until its maker, which waits for it, makes the next one. */
	HOSTED_STEP_HEARD,
	HOSTED_STEPS,
};

/* What became of a thread that carried its processor (kernel/carries.c, counted in kernel/times_test.c). */
enum hosted_carry {
	/* It began to, and then slept with nobody else in the guest at work, for which it leaves. */
	HOSTED_CARRY_BEGUN,
	HOSTED_CARRY_LAST,
	/* It was woken and went on in its compartment. Of those, by the kernel's process. */
	HOSTED_CARRY_WOKEN,
	HOSTED_CARRY_RUNG_OUTSIDE,
	/* The processor's own thread went on with it: for its timer, for a task, and for anything else. */
	HOSTED_CARRY_TIMER,
	HOSTED_CARRY_TASK,
	HOSTED_CARRY_REST,
	HOSTED_CARRIES_COUNTED,
};

#ifdef CONFIG_HOSTED_TEST_SPENT
void hosted_carried_count(enum hosted_carry what);
/* The processor's own thread goes on with it, as these interrupts wait. */
void hosted_carried_taken(unsigned long waiting);
/*
 * The current task goes back to its program: how long it is since it was woken, if it was since the last time. In the
 * kernel's log with hosted_spent_say().
 */
void hosted_woken_back(void);
void hosted_wakes_say(void);
#else
static inline void hosted_carried_count(enum hosted_carry what) { }
static inline void hosted_carried_taken(unsigned long waiting) { }
#endif

/* What happens to a task, for the moments of a run (kernel/times_test.c). */
enum hosted_moment {
	/* In its compartment: it comes into the kernel's code, goes back to its program, and leaves in the middle. */
	HOSTED_MOMENT_ENTER,
	HOSTED_MOMENT_RETURN,
	HOSTED_MOMENT_LEAVE,
	/* It was stopped in its program. */
	HOSTED_MOMENT_STOP,
	/* The kernel's process begins what it asks for, and is done with that. */
	HOSTED_MOMENT_BEGIN,
	HOSTED_MOMENT_END,
	/* It is done with an enum hosted_step. */
	HOSTED_MOMENT_STEP,
	/* It made a task, runs another program, and ends. */
	HOSTED_MOMENT_MADE,
	HOSTED_MOMENT_EXEC,
	HOSTED_MOMENT_EXIT,
	/* It wakes a task, and its processor goes on with another one. */
	HOSTED_MOMENT_WAKING,
	HOSTED_MOMENT_SWITCH,
	HOSTED_MOMENTS,
};

/* What becomes of the host process of a program that ended (mm/leave.c, counted in kernel/steps_test.c). */
enum hosted_kept {
	/* The next child of its maker has it. */
	HOSTED_KEPT_NEXT,
	/* It goes: a signal ended the program; its maker starts none after another, waited for something else, or is gone. */
	HOSTED_KEPT_SIGNAL,
	HOSTED_KEPT_ALONE,
	/* The program was another user, had other rights or was in another namespace than its maker. */
	HOSTED_KEPT_OTHER,
	/* Somebody has a hold on its memory still, or it is registered for barriers. */
	HOSTED_KEPT_HELD,
	/* The host would not, as where it had more than one thread's channel or has one ready already. */
	HOSTED_KEPT_REFUSED,
	HOSTED_KEPTS,
};

struct task_struct;

#ifdef CONFIG_HOSTED_TEST_SPENT
void hosted_kept_count(enum hosted_kept what);
#else
static inline void hosted_kept_count(enum hosted_kept what) { }
#endif

#ifdef CONFIG_HOSTED_TEST_SPENT
void hosted_moment(enum hosted_moment what, unsigned long first, unsigned long second, unsigned long third,
		   unsigned long fourth);
/*
 * One of the current task's call `number`, or of what else it asks for (HOSTED_SPENT_MEMORY and the one behind it).
 * `since` is when its program began to run again on the host's counter, or 0.
 */
void hosted_moment_call(enum hosted_moment what, long number, unsigned long since);
/* The current task is done with `step`, if it is a child whose maker's call was seen. */
void hosted_step(enum hosted_step step);
/* Its code is about to run. */
void hosted_step_runs(void);
/* It begins the call `number`, in its compartment or out of it. */
void hosted_step_call(long number);
/* It makes `task`. */
void hosted_step_made(struct task_struct *task, bool is_thread);
/* It is done, and its maker hears of it next. */
void hosted_step_over(void);
/* It touched memory that it did not have, and the kernel's process handled that in `took` nanoseconds. */
void hosted_step_touched(void);
void hosted_step_touched_outside(u64 took);
#else
static inline void hosted_step(enum hosted_step step) { }
static inline void hosted_step_runs(void) { }
static inline void hosted_step_made(struct task_struct *task, bool is_thread) { }
static inline void hosted_step_over(void) { }
#endif

/* Why the host was told of a part of an address space (mm/space.c). */
enum hosted_spent_why {
	/* The page a process touched, and those around it. */
	HOSTED_SPENT_FAULT,
	/* A flush: of the whole address space, of a range of it, of one page. */
	HOSTED_SPENT_FLUSH_ALL,
	/* One of an address space that others change at the same time. */
	HOSTED_SPENT_FLUSH_BESIDE,
	/* One of an address space that nobody uses any more. */
	HOSTED_SPENT_FLUSH_ENDED,
	HOSTED_SPENT_FLUSH_RANGE,
	HOSTED_SPENT_FLUSH_PAGE,
	/* Anything else, as memory a driver gives or the end of a run. */
	HOSTED_SPENT_OTHER,
	HOSTED_SPENT_WHYS,
};

/* What became of the page that a program touched, by which its touches are told apart (mm/fault.c). */
enum hosted_spent_touch {
	/* A new page, and one that was only read so far, so that it was the one page of zeros. */
	HOSTED_SPENT_TOUCH_NEW,
	HOSTED_SPENT_TOUCH_ZERO,
	/* Written to while others may have it: it was copied, or nobody had it any more. */
	HOSTED_SPENT_TOUCH_COPIED,
	HOSTED_SPENT_TOUCH_ALONE,
	/* It was in the tables, as fork leaves it, but the program had not used it. */
	HOSTED_SPENT_TOUCH_UNUSED,
	/* A page of a file, or of memory that is shared: it was there, or had to be read first. */
	HOSTED_SPENT_TOUCH_FILE,
	HOSTED_SPENT_TOUCH_FILE_READ,
	/* All else, as a page that another thread touched just before. */
	HOSTED_SPENT_TOUCH_REST,
	HOSTED_SPENT_TOUCHES,
};

/* How a program's touch of a page of a file that is only read ended in its compartment (mm/space.c). */
enum hosted_file_touch {
	/* There, with nobody in the kernel's process woken. */
	HOSTED_FILE_DONE,
	/* Written to: the program's process copied it from the file, with nobody else woken either. */
	HOSTED_FILE_COPIED,
	/* It left: no program had the page before. */
	HOSTED_FILE_FIRST,
	/* It left: the program's process has no handle of the file, as with the first page that it gets of one. */
	HOSTED_FILE_NO_HANDLE,
	/* It left for something else, as a lock that somebody has. */
	HOSTED_FILE_REST,
	HOSTED_FILE_TOUCHES,
	/* It is no such page, and not counted. */
	HOSTED_FILE_NONE = HOSTED_FILE_TOUCHES,
};

/* What is encrypted or decrypted a page at a time: what files of /data hold, and a disk of the guest's. */
enum hosted_spent_cipher {
	HOSTED_SPENT_FILE_READ,
	HOSTED_SPENT_FILE_WRITTEN,
	HOSTED_SPENT_DISK_READ,
	HOSTED_SPENT_DISK_WRITTEN,
	HOSTED_SPENT_CIPHERS,
};

/* What a thread left for that is no system call. */
#define HOSTED_SPENT_MEMORY	(-1L)
#define HOSTED_SPENT_REST	(-2L)

/* What became of a page that the kernel's code in a compartment was to put into its process's queue. */
enum hosted_spent_queue {
	/* It went there: a new one, one whose place in the kernel's memory held something, or its own. */
	HOSTED_SPENT_QUEUED_NEW,
	HOSTED_SPENT_QUEUED_BEHIND,
	HOSTED_SPENT_QUEUED_AGAIN,
	/* Of all these, those that the kernel put into the program's tables itself: nobody left for them. */
	HOSTED_SPENT_QUEUED_AT_ONCE,
	/* The kernel's code may put nothing there now, or there is no room. */
	HOSTED_SPENT_QUEUE_CLOSED,
	HOSTED_SPENT_QUEUE_FULL,
	/* The host has yet to have back what as many pages before held (mm/own.c). */
	HOSTED_SPENT_QUEUE_BEHIND_FULL,
	/* The page is in the kernel's memory, the process's own and moved or on its way, or another's. */
	HOSTED_SPENT_QUEUE_KERNELS,
	HOSTED_SPENT_QUEUE_MOVED,
	HOSTED_SPENT_QUEUE_OTHERS,
	/* It is new all the same: the slots that the host offered were used up, or it changed meanwhile. */
	HOSTED_SPENT_QUEUE_REST,
	HOSTED_SPENT_QUEUES,
};

struct hosted_queue;

#ifdef CONFIG_HOSTED_TEST_SPENT
/*
 * Of the `pages` pages from `at`, at `guest` in the host's space `space`, the first `done` went into
 * `queue`. Each of those is counted, and why the next one did not go.
 */
void hosted_spent_queued(const struct hosted_queue *queue, unsigned long space, unsigned long guest,
			 unsigned long pages, unsigned long at, unsigned long done);
/* `pages` of those are in the program's tables already. */
void hosted_spent_at_once(unsigned long pages);
/* In mm/own.c: why the page at `at` does not go to the process of `space` at `guest`. */
enum hosted_spent_queue hosted_spent_owner(unsigned long at, unsigned long space, unsigned long guest);
/* In mm/own.c, and before a page goes: whether the kernel's memory may hold something at its place. */
void hosted_spent_page_goes(bool behind);

/*
 * How long the kernel's code runs in the compartments, and the programs' own between that: the current
 * thread came into it for `number` (a system call's or one of the above), goes back to its program, left
 * it in the middle, or was stopped in its program by its host process.
 */
void hosted_spent_enters(long number);
void hosted_spent_returns(void);
void hosted_spent_leaves(void);
void hosted_spent_stopped(void);
/* In kernel/time.c: the processor's counter, the same one in and out of a compartment. 0 when not known. */
u64 hosted_spent_counter(void);
/* In kernel/time.c: how often the kernel read the counter for a time, in and out of the compartments. */
u64 hosted_clock_reads(void);

/* The current task had the host do `what` for a file since `began`, on hosted_spent_now()'s clock (kernel/waits.c). */
void hosted_waits_host(const char *what, u64 began);
/* The current task begins a request at `now`, for the look at those that take long (kernel/waits.c). */
void hosted_waits_begins(u64 now);
/* Says in the log what the named threads waited for since this was last asked. */
void hosted_waits_say(void);
/* The host wants to know what every task waits for (HOSTED_IRQ_TASKS, kernel/waits.c). */
void hosted_tasks_interrupt(void);

/* What a task's request began with. */
struct hosted_spent_began {
	u64 at;
	u64 ran;
	u64 queued;
	unsigned long slept;
};

/* The current task begins what `number` is, a system call's or one of the above, and is done with it. */
void hosted_spent_begins(struct hosted_spent_began *began, long number);
void hosted_spent_ends(const struct hosted_spent_began *began);

u64 hosted_spent_now(void);
/* What the current task had the host do since `since`, on hosted_spent_now()'s clock. */
void hosted_spent_did(enum hosted_spent_what what, u64 since);
void hosted_spent_reached(unsigned long count, bool write, u64 since);
/*
 * The tables were gone through once: the host was told of `pages` pages that are there, in `runs` calls
 * that also tell of those that are not, and `known` pages were passed over as it knew them.
 */
void hosted_spent_told(enum hosted_spent_why why, unsigned long runs, unsigned long pages,
		       unsigned long known);
/*
 * A program's touch is over, which found `before` in the tables for its page and left `after`.
 * `anonymous` is whether the page is of no file, `write` whether it was a write, and `fault` what the
 * kernel said to it, with VM_FAULT_MAJOR also when that was before it was asked once more.
 */
void hosted_spent_touched(pte_t before, pte_t after, bool anonymous, bool write, vm_fault_t fault);
/* With a touch of a file's page, `bytes` further on were mapped too, or none (mm/space.c). */
void hosted_spent_further(unsigned long bytes);
void hosted_spent_file(enum hosted_file_touch how);
/* What the tables hold for the page at `address`, with the lock of the address space (mm/space.c). */
pte_t hosted_page_entry(struct mm_struct *mm, unsigned long address);
/* How many pages the host was told of for `why` since the start, and how many it was known to know. */
void hosted_spent_told_of(enum hosted_spent_why why, u64 *pages, u64 *known);
/* How often the tables were gone through for `why` since the start. */
u64 hosted_spent_told_times(enum hosted_spent_why why);

/* A page went through the cipher since `since`, on hosted_spent_now()'s clock. */
void hosted_spent_ciphered(enum hosted_spent_cipher what, u64 since);

/* The host compared `pieces` pieces of a file with their list, for a call that began at `since`. */
void hosted_spent_compared(unsigned long pieces, u64 since);

/* Says all of it in the kernel's log, since the start. */
void hosted_spent_say(void);
#else
static inline void hosted_spent_queued(const struct hosted_queue *queue, unsigned long space,
				       unsigned long guest, unsigned long pages, unsigned long at,
				       unsigned long done)
{
}

static inline void hosted_spent_at_once(unsigned long pages)
{
}

static inline void hosted_spent_page_goes(bool behind)
{
}

static inline void hosted_spent_enters(long number)
{
}

static inline void hosted_spent_returns(void)
{
}

static inline void hosted_spent_leaves(void)
{
}

static inline void hosted_spent_stopped(void)
{
}

struct hosted_spent_began {
};

static inline void hosted_waits_host(const char *what, u64 began)
{
}

static inline void hosted_waits_say(void)
{
}

static inline void hosted_spent_begins(struct hosted_spent_began *began, long number)
{
}

static inline void hosted_spent_ends(const struct hosted_spent_began *began)
{
}

static inline u64 hosted_spent_now(void)
{
	return 0;
}

static inline void hosted_spent_did(enum hosted_spent_what what, u64 since)
{
}

static inline void hosted_spent_reached(unsigned long count, bool write, u64 since)
{
}

static inline void hosted_spent_told(enum hosted_spent_why why, unsigned long runs,
				     unsigned long pages, unsigned long known)
{
}

static inline void hosted_spent_further(unsigned long bytes)
{
}

static inline void hosted_spent_file(enum hosted_file_touch how)
{
}

static inline void hosted_spent_touched(pte_t before, pte_t after, bool anonymous, bool write,
					vm_fault_t fault)
{
}

static inline pte_t hosted_page_entry(struct mm_struct *mm, unsigned long address)
{
	return __pte(0);
}

static inline void hosted_spent_ciphered(enum hosted_spent_cipher what, u64 since)
{
}

static inline void hosted_spent_compared(unsigned long pieces, u64 since)
{
}

static inline void hosted_spent_say(void)
{
}

static inline void hosted_spent_told_of(enum hosted_spent_why why, u64 *pages, u64 *known)
{
	*pages = 0;
	*known = 0;
}

static inline u64 hosted_spent_told_times(enum hosted_spent_why why)
{
	return 0;
}

#endif

#endif
