/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_LOCK_WAIT_H
#define _ASM_HOSTED_LOCK_WAIT_H

/*
 * Locks whose waiters sleep on the host (CONFIG_HOSTED_LOCK_WAIT, kernel/lock_wait.c).
 *
 * A processor of the kernel is a host thread, and the kernel's code may run in the process of the
 * program that called it. The host may then keep a holder from running for as long as it likes: the
 * user suspends the process, or it has a low priority on a busy computer. So a lock says which
 * processor has it, a waiter has the host run that one, and sleeps until the lock is let go of.
 *
 * The word of a spinlock, 0 when it is free:
 *
 *   bits 0 to 13   the processor that has it, plus 1
 *   bit 15         somebody has a place among those that wait: who lets go of it wakes
 *   bits 16 to 29  the processor that gets it next, plus 1
 *
 * One that begins to sleep has a place on the host, which it keeps until it has the lock, also while
 * an interrupt has it awake. A lock that is let go of goes to the processor that gets it next, without
 * being free between. Otherwise it is free, the bit that somebody waits stays, and the one of those
 * that sleep which has waited longest is woken. Another one may be faster. But whoever takes a lock
 * that was free while somebody has a place makes the one that has waited longest the next, asleep or
 * not. Only who has the lock does that, or takes the bit away, so nobody else is in its way.
 *
 * So of two that get the lock one after the other, one had waited longest. A processor with a place,
 * and with the bit in the word, that A others are before is passed by 2 * A + 1 times at most: by each
 * of the A and by one that was faster before it, and by one that is faster before its own turn. One
 * that is the next already is among the A. Each other processor is before it once at most, as its next
 * place is behind.
 *
 * Both changes of the word, taking it and letting go of it, may be done twice by the same processor
 * with nothing lost, as the process whose thread did the first may end before it knew. One that was
 * seen free and has this processor's number was taken by it. One that has another number, or none,
 * was let go of. A lock that this processor had already is seen taken, and is never taken twice. The
 * bit that somebody waits is set by an instruction that may be done twice as well.
 *
 * Order: both are full barriers. x86-64's locked instruction is one, and on ARM64 the kernel puts
 * one on each side of raw_cmpxchg(). So nothing is needed for smp_mb__after_spinlock().
 */

#include <linux/atomic.h>
#include <linux/types.h>
#include <asm-generic/spinlock_types.h>
#include <asm/stack.h>

#define HOSTED_LOCK_OWNER	0x3fffU
#define HOSTED_LOCK_SLEEPS	0x8000U
#define HOSTED_LOCK_NEXT	16

/* What hosted_host->lock_wait() is told: the processor takes interrupts, and it has a place. */
#define HOSTED_WAIT_INTERRUPTS	1UL
#define HOSTED_WAIT_PLACE	2UL

/* Which sleepers hosted_host->lock_kick() wakes, but for the number of one, plus 1. */
#define HOSTED_KICK_LONGEST	0UL
#define HOSTED_KICK_ALL		(~0UL)

/* This processor, as a lock's word has it. */
#define hosted_lock_me ((u32)hosted_this_cpu + 1)

void hosted_spin_lock_slow(arch_spinlock_t *lock);
void hosted_spin_unlock_slow(arch_spinlock_t *lock, u32 had);

/*
 * Puts `new` in the word if it has `old`, and gives what it had. What finishes the work of a thread
 * that ended knows this instruction by its mark, and does it once more.
 */
static __always_inline u32 hosted_lock_exchange(arch_spinlock_t *lock, u32 old, u32 new)
{
#ifdef CONFIG_HOSTED_ARM64
	return raw_cmpxchg(&lock->val.counter, old, new);
#else
	asm volatile("lock cmpxchgl %2, %1 # kept: twice"
		     : "+a" (old), "+m" (lock->val.counter)
		     : "r" (new)
		     : "cc", "memory");
	return old;
#endif
}

static __always_inline u32 hosted_lock_seen(arch_spinlock_t *lock)
{
	return (u32)arch_atomic_read(&lock->val);
}

/* Somebody waits for the lock. */
static __always_inline void hosted_lock_sleeps(arch_spinlock_t *lock)
{
#ifdef CONFIG_HOSTED_ARM64
	smp_mb__before_atomic();
	arch_atomic_or(HOSTED_LOCK_SLEEPS, &lock->val);
	smp_mb__after_atomic();
#else
	asm volatile("lock orl %1, %0 # kept: twice"
		     : "+m" (lock->val.counter)
		     : "ir" (HOSTED_LOCK_SLEEPS)
		     : "cc", "memory");
#endif
}

/* One that is free while others wait is not taken here: they come first, or who waits with them. */
static __always_inline int arch_spin_trylock(arch_spinlock_t *lock)
{
	u32 me = hosted_lock_me, had;

	if (hosted_lock_seen(lock))
		return 0;
	had = hosted_lock_exchange(lock, 0, me);
	return !had || (had & HOSTED_LOCK_OWNER) == me;
}

static __always_inline void arch_spin_lock(arch_spinlock_t *lock)
{
	if (unlikely(!arch_spin_trylock(lock)))
		hosted_spin_lock_slow(lock);
}

static __always_inline void arch_spin_unlock(arch_spinlock_t *lock)
{
	u32 me = hosted_lock_me, had = hosted_lock_exchange(lock, me, 0);

	if (unlikely(had != me))
		hosted_spin_unlock_slow(lock, had);
}

static __always_inline int arch_spin_value_unlocked(arch_spinlock_t lock)
{
	return !lock.val.counter;
}

static __always_inline int arch_spin_is_locked(arch_spinlock_t *lock)
{
	return (hosted_lock_seen(lock) & HOSTED_LOCK_OWNER) != 0;
}

/* One that waits awake is not in the word yet. It is for a moment only. */
static __always_inline int arch_spin_is_contended(arch_spinlock_t *lock)
{
	return hosted_lock_seen(lock) > HOSTED_LOCK_OWNER;
}

#define arch_spin_trylock	arch_spin_trylock
#define arch_spin_lock		arch_spin_lock
#define arch_spin_unlock	arch_spin_unlock
#define arch_spin_is_locked	arch_spin_is_locked
#define arch_spin_is_contended	arch_spin_is_contended

/*
 * The lock of one writer or many readers, of the same type as the generic one:
 *
 *   bits 0 to 13   the processor that writes, plus 1
 *   bit 14         a writer waits: no reader comes in but in an interrupt
 *   bit 15         somebody sleeps, or may
 *   from bit 16    how many read
 *
 * All but one of those that wait are in the queue of `wait_lock`, so they come in its order. Which
 * processors read is in a word of each processor's own (kernel/lock_wait.c), where a writer that
 * waits finds whom to have run.
 */
void arch_read_lock(arch_rwlock_t *lock);
int arch_read_trylock(arch_rwlock_t *lock);
void arch_read_unlock(arch_rwlock_t *lock);
void arch_write_lock(arch_rwlock_t *lock);
int arch_write_trylock(arch_rwlock_t *lock);
void arch_write_unlock(arch_rwlock_t *lock);

#define arch_rwlock_is_contended(lock)	arch_spin_is_locked(&(lock)->wait_lock)

#endif
