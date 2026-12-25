// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Locks whose waiters sleep on the host (asm/lock_wait.h).
 *
 * All sleeping is in the kernel's own process: the call to the host leaves the program's process by
 * itself. So one that ends takes no waiter with it, only a holder, whose work the kernel's process
 * then finishes.
 *
 * A waiter waits awake for a moment first, as most locks are held for less than it takes to sleep and
 * be woken. It does not when another one sleeps already: then the lock was held for that long.
 */

#include <linux/atomic.h>
#include <linux/cpumask.h>
#include <linux/export.h>
#include <linux/percpu.h>
#include <linux/preempt.h>
#include <linux/spinlock.h>

#include <asm/host.h>
#include <asm/lock_wait.h>

/* How often a waiter looks before it sleeps: about as long as sleeping and being woken takes. */
#ifdef CONFIG_HOSTED_ARM64
#define LOOKS	1024
#else
#define LOOKS	128
#endif

#define RW_WAITS	0x4000
#define RW_READER	(1 << 16)

/* A processor's number, plus 1, is in the 14 bits of a lock's word. */
static_assert(NR_CPUS < HOSTED_LOCK_OWNER);

static void __lockfunc sleep_for(atomic_t *word, u32 value, u32 holder, unsigned long place)
{
	hosted_host->lock_wait((const unsigned int *)&word->counter, value, holder,
			       (hosted_irqs_on ? HOSTED_WAIT_INTERRUPTS : 0) | place);
}

static void __lockfunc wake(atomic_t *word, unsigned long who)
{
	hosted_host->lock_kick((const unsigned int *)&word->counter, who);
}

/* Gives back this processor's place, if it has one. The one that has waited longest, plus 1, or 0. */
static u32 __lockfunc longest(arch_spinlock_t *lock)
{
	return hosted_host->lock_got((const unsigned int *)&lock->val.counter);
}

/*
 * This processor has the lock, and the word says that somebody waits. Nobody but it makes a processor
 * the next or takes that bit away, so neither exchange finds another word.
 */
static void __lockfunc settle(arch_spinlock_t *lock, bool given)
{
	u32 mine = hosted_lock_me | HOSTED_LOCK_SLEEPS, next = longest(lock);

	if (next) {
		/* After one that was given it, one that is faster may have it once. */
		if (!given)
			hosted_lock_exchange(lock, mine, mine | next << HOSTED_LOCK_NEXT);
		return;
	}
	/*
	 * One that got its place since may have set the bit before it was taken away here. One that gets
	 * its place after this looks at the word again before it sleeps.
	 */
	hosted_lock_exchange(lock, mine, hosted_lock_me);
	if (longest(lock))
		hosted_lock_sleeps(lock);
}

/* The lock is another processor's, or others wait for it. */
void __lockfunc hosted_spin_lock_slow(arch_spinlock_t *lock)
{
	u32 me = hosted_lock_me, looks = 0;
	bool place = false;

	for (;;) {
		u32 seen = hosted_lock_seen(lock), sleeps, had;
		u32 owner = seen & HOSTED_LOCK_OWNER;

		/* It was given to this processor. Without a place it had the lock before, and waits. */
		if (place && owner == me) {
			smp_mb();
			settle(lock, true);
			return;
		}
		if (!owner) {
			sleeps = place ? HOSTED_LOCK_SLEEPS : seen & HOSTED_LOCK_SLEEPS;
			had = hosted_lock_exchange(lock, seen, me | sleeps);
			if (had != seen && (had & HOSTED_LOCK_OWNER) != me)
				continue;
			if (sleeps)
				settle(lock, false);
			return;
		}
		if (!(seen & HOSTED_LOCK_SLEEPS)) {
			if (!place && looks < LOOKS) {
				looks++;
				cpu_relax();
			} else {
				hosted_lock_sleeps(lock);
			}
			continue;
		}
		sleep_for(&lock->val, seen, owner, owner == me ? 0 : HOSTED_WAIT_PLACE);
		place = owner != me;
	}
}
EXPORT_SYMBOL(hosted_spin_lock_slow);

/* Letting go of the lock found `had` in its word, which is more than that this processor has it. */
void __lockfunc hosted_spin_unlock_slow(arch_spinlock_t *lock, u32 had)
{
	u32 me = hosted_lock_me;

	while ((had & HOSTED_LOCK_OWNER) == me) {
		u32 next = had >> HOSTED_LOCK_NEXT;
		u32 seen = hosted_lock_exchange(lock, had, next | (had & HOSTED_LOCK_SLEEPS));

		if (seen == had) {
			wake(&lock->val, next ?: HOSTED_KICK_LONGEST);
			return;
		}
		had = seen;
	}
	/*
	 * It was let go of before, by a thread that ended and may not have woken anybody. Whoever is
	 * woken for nothing looks at the word and sleeps again.
	 */
	wake(&lock->val, HOSTED_KICK_ALL);
}
EXPORT_SYMBOL(hosted_spin_unlock_slow);

/*
 * The locks this processor reads, for a writer that waits: the word counts readers and names none. A
 * reader is not preempted, and an interrupt lets go of what it took before it returns, so the
 * processor alone writes this. More locks than there is room for only make a writer take the
 * processor for a reader of its own.
 */
struct reads {
	unsigned int count;
	arch_rwlock_t *of[4];
};

static DEFINE_PER_CPU(struct reads, hosted_reads);

static __always_inline void reads(arch_rwlock_t *lock)
{
	struct reads *mine = raw_cpu_ptr(&hosted_reads);
	unsigned int at = mine->count;

	if (at < ARRAY_SIZE(mine->of))
		WRITE_ONCE(mine->of[at], lock);
	barrier();
	WRITE_ONCE(mine->count, at + 1);
}

static __always_inline void reads_no_more(arch_rwlock_t *lock)
{
	struct reads *mine = raw_cpu_ptr(&hosted_reads);
	unsigned int last = mine->count - 1, at;

	/* The last one goes to the place of the one that is let go of. */
	for (at = 0; at < last && at < ARRAY_SIZE(mine->of); at++) {
		if (mine->of[at] != lock)
			continue;
		if (last < ARRAY_SIZE(mine->of))
			WRITE_ONCE(mine->of[at], mine->of[last]);
		else
			WRITE_ONCE(mine->of[at], NULL);
		break;
	}
	barrier();
	WRITE_ONCE(mine->count, last);
}

/* A processor that reads, plus 1, or 0 when none says so. */
static u32 __lockfunc reader_of(arch_rwlock_t *lock)
{
	unsigned int cpu, at;

	for_each_online_cpu(cpu) {
		struct reads *its = per_cpu_ptr(&hosted_reads, cpu);
		unsigned int count = READ_ONCE(its->count);

		if (count > ARRAY_SIZE(its->of))
			return cpu + 1;
		for (at = 0; at < count; at++) {
			if (READ_ONCE(its->of[at]) == lock)
				return cpu + 1;
		}
	}
	return 0;
}

/* Sleeps until the word has none of `bits`, and gives what it has. */
static u32 __lockfunc rw_wait(arch_rwlock_t *lock, u32 bits)
{
	u32 looks = 0;

	for (;;) {
		u32 seen = atomic_read(&lock->cnts), wants, owner;

		if (!(seen & bits))
			return seen;
		if (looks < LOOKS) {
			looks++;
			cpu_relax();
			continue;
		}
		wants = seen | HOSTED_LOCK_SLEEPS;
		if (wants != seen && atomic_cmpxchg(&lock->cnts, seen, wants) != seen)
			continue;
		owner = (seen & HOSTED_LOCK_OWNER) ?: reader_of(lock);
		sleep_for(&lock->cnts, wants, owner, 0);
	}
}

/* One reader less. A writer that sleeps hears of each, and finds the next one to wait for. */
static __always_inline void reader_leaves(arch_rwlock_t *lock)
{
	u32 now = atomic_sub_return_release(RW_READER, &lock->cnts);

	if (unlikely(now & HOSTED_LOCK_SLEEPS))
		wake(&lock->cnts, HOSTED_KICK_ALL);
}

int __lockfunc arch_read_trylock(arch_rwlock_t *lock)
{
	u32 seen = atomic_read(&lock->cnts);

	if (seen & (HOSTED_LOCK_OWNER | RW_WAITS))
		return 0;
	seen = atomic_add_return_acquire(RW_READER, &lock->cnts);
	if (unlikely(seen & (HOSTED_LOCK_OWNER | RW_WAITS))) {
		reader_leaves(lock);
		return 0;
	}
	reads(lock);
	return 1;
}
EXPORT_SYMBOL(arch_read_trylock);

void __lockfunc arch_read_lock(arch_rwlock_t *lock)
{
	u32 seen = atomic_add_return_acquire(RW_READER, &lock->cnts);

	if (unlikely(seen & (HOSTED_LOCK_OWNER | RW_WAITS))) {
		if (in_interrupt()) {
			/*
			 * The code that was interrupted may read the lock, and a writer that waits would
			 * wait for that. So only one that writes keeps an interrupt out.
			 */
			rw_wait(lock, HOSTED_LOCK_OWNER);
		} else {
			reader_leaves(lock);
			arch_spin_lock(&lock->wait_lock);
			atomic_add(RW_READER, &lock->cnts);
			rw_wait(lock, HOSTED_LOCK_OWNER);
			arch_spin_unlock(&lock->wait_lock);
		}
		smp_acquire__after_ctrl_dep();
	}
	reads(lock);
}
EXPORT_SYMBOL(arch_read_lock);

void __lockfunc arch_read_unlock(arch_rwlock_t *lock)
{
	reads_no_more(lock);
	reader_leaves(lock);
}
EXPORT_SYMBOL(arch_read_unlock);

int __lockfunc arch_write_trylock(arch_rwlock_t *lock)
{
	return !atomic_read(&lock->cnts) &&
	       !atomic_cmpxchg_acquire(&lock->cnts, 0, hosted_lock_me);
}
EXPORT_SYMBOL(arch_write_trylock);

void __lockfunc arch_write_lock(arch_rwlock_t *lock)
{
	u32 me = hosted_lock_me, seen;

	if (likely(!atomic_cmpxchg_acquire(&lock->cnts, 0, me)))
		return;
	arch_spin_lock(&lock->wait_lock);
	atomic_or(RW_WAITS, &lock->cnts);
	/* Neither a writer nor a reader. Who sleeps still hears of it when this one is done. */
	do {
		seen = rw_wait(lock, ~(RW_WAITS | HOSTED_LOCK_SLEEPS));
	} while (atomic_cmpxchg_acquire(&lock->cnts, seen, me | (seen & HOSTED_LOCK_SLEEPS)) != seen);
	arch_spin_unlock(&lock->wait_lock);
}
EXPORT_SYMBOL(arch_write_lock);

void __lockfunc arch_write_unlock(arch_rwlock_t *lock)
{
	u32 had = atomic_fetch_andnot_release(HOSTED_LOCK_OWNER | HOSTED_LOCK_SLEEPS, &lock->cnts);

	if (unlikely(had & HOSTED_LOCK_SLEEPS))
		wake(&lock->cnts, HOSTED_KICK_ALL);
}
EXPORT_SYMBOL(arch_write_unlock);

/* A loop waited awake for long (asm/vdso/processor.h). */
void notrace hosted_relaxed(void)
{
	hosted_host->lock_spun();
}
EXPORT_SYMBOL(hosted_relaxed);
