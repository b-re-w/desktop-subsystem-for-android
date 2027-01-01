/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_GETTIMEOFDAY_H
#define _ASM_HOSTED_VDSO_GETTIMEOFDAY_H

/*
 * What the kernel's vDSO code (lib/vdso/gettimeofday.c) needs of the processor and of the host:
 * the counter, and the system calls it makes when the page does not have the answer. It runs in
 * a guest process's program.
 */

#ifndef __ASSEMBLY__

#include <vdso/clocksource.h>
#include <vdso/time64.h>
#include <asm/unistd.h>

#ifndef CONFIG_HOSTED_ARM64
/* x86-64's Linux has time() here too; ARM64's never had the call. */
#define VDSO_HAS_TIME		1
#endif
#define VDSO_HAS_CLOCK_GETRES	1

/*
 * x86-64: the bits of TSC_AUX in which the host says by how much the processor's counter is behind
 * the kernel's, in pieces of so many counts (as a power of two). The host has the same two
 * numbers, LAG_BITS and LAG_GRAIN in dsx/syscall/counter.rs.
 */
#define HOSTED_COUNTER_LAG		((1U << 18) - 1)
#define HOSTED_COUNTER_LAG_GRAIN	5
/*
 * The highest of those bits, LAG_NEAR there: the counter is behind by something between nothing and what the
 * others say, and nobody found out by how much. The reading is given all of it, so that it is never before one that
 * somebody made earlier, and is given only once the kernel's counter is there. That takes a few us, and to
 * leave for the kernel's takes ten times as long. But to find it out takes less than some hundred such waits, so one
 * reading in HOSTED_COUNTER_ASKS is the kernel's process's, which has it found out.
 */
#define HOSTED_COUNTER_NEAR		(1U << 17)
#define HOSTED_COUNTER_ASKS_SHIFT	6

/* What a counter that cannot be used now reads as. No counter gets there. */
#define HOSTED_NO_CYCLES	(~0ULL)

#if !defined(CONFIG_HOSTED_WASM) || defined(BUILD_VDSO)
static __always_inline long hosted_vdso_call(long number, unsigned long first,
					     unsigned long second)
{
#ifdef CONFIG_HOSTED_ARM64
	register long call asm("x8") = number;
	register unsigned long x0 asm("x0") = first;
	register unsigned long x1 asm("x1") = second;

	asm volatile("svc #0" : "+r" (x0) : "r" (call), "r" (x1) : "memory");
	return x0;
#else
	long result;

	asm volatile("syscall" : "=a" (result) : "0" (number), "D" (first), "S" (second)
		     : "rcx", "r11", "memory");
	return result;
#endif
}

static __always_inline long gettimeofday_fallback(struct __kernel_old_timeval *time,
						  struct timezone *zone)
{
	return hosted_vdso_call(__NR_gettimeofday, (unsigned long)time, (unsigned long)zone);
}

static __always_inline long clock_gettime_fallback(clockid_t clock,
						   struct __kernel_timespec *time)
{
	return hosted_vdso_call(__NR_clock_gettime, clock, (unsigned long)time);
}

static __always_inline long clock_getres_fallback(clockid_t clock,
						  struct __kernel_timespec *time)
{
	return hosted_vdso_call(__NR_clock_getres, clock, (unsigned long)time);
}
#endif

/*
 * The processor's counter, read after everything before it and before every load after it: the
 * page is looked at again after the reading, to see that it was not written meanwhile.
 *
 * On x86-64 one instruction reads the counter and, of the same processor at the same moment,
 * TSC_AUX, in which the host says the page's epoch and by how much the counter is behind the
 * kernel's, once it found that out to within the page's slack. A thread that moves to another
 * processor in between cannot mix the two.
 *
 * Two processes' counters are not equal, and those of a computer's own processors need not be.
 * So the reading is given only once `slack` counts went by: whoever reads after the program had
 * it, whether another process or the kernel, then reads no earlier time. A counter that went
 * back in between, as after the computer's sleep, ends the wait too; the page was written then,
 * and the reading is made again.
 */
static __always_inline u64 hosted_vdso_counter(const struct vdso_time_data *vd)
{
#if defined(CONFIG_HOSTED_WASM) && !defined(BUILD_VDSO)
	/* The kernel is no code of the processor whose counter this is. */
	return HOSTED_NO_CYCLES;
#elif defined(CONFIG_HOSTED_ARM64)
	u64 cycles;

	asm volatile("isb\n\tmrs %0, cntvct_el0\n\tisb" : "=r" (cycles) : : "memory");
	return cycles;
#else
	u32 slack = READ_ONCE(vd->arch_data.slack);
	u32 low, high, beside;
	u64 cycles;

	asm volatile("rdtscp\n\tlfence" : "=a" (low), "=d" (high), "=c" (beside) : : "memory");
	if (unlikely((beside & ~HOSTED_COUNTER_LAG) != READ_ONCE(vd->arch_data.epoch)))
		return HOSTED_NO_CYCLES;
	cycles = (u64)high << 32 | low;
	beside &= HOSTED_COUNTER_LAG;
	if (unlikely(beside & HOSTED_COUNTER_NEAR)) {
		/* Any bits of a counter that goes by more than one each time, mixed: nothing counts the readings. */
		if (!(low * 0x9e3779b1U >> (32 - HOSTED_COUNTER_ASKS_SHIFT)))
			return HOSTED_NO_CYCLES;
		beside &= ~HOSTED_COUNTER_NEAR;
		slack += beside << HOSTED_COUNTER_LAG_GRAIN;
	}
	do {
		asm volatile("rdtsc\n\tlfence" : "=a" (low), "=d" (high) : : "memory");
	} while (((u64)high << 32 | low) - cycles < slack);
	return cycles + ((u64)beside << HOSTED_COUNTER_LAG_GRAIN);
#endif
}

/*
 * The host's own function for the time, which the host keeps in every process at the same place
 * before the pages of the time. `vd` is the page that says where, which is not the first one in a
 * time namespace.
 */
static __always_inline long hosted_vdso_host_clock(const struct vdso_time_data *vd,
						   clockid_t clock,
						   struct __kernel_timespec *time)
{
	long (*host)(clockid_t clock, struct __kernel_timespec *time);

	host = (void *)((unsigned long)&vdso_u_time_data - vd->arch_data.host_clock);
	return host(clock, time);
}

static __always_inline u64 __arch_get_hw_counter(s32 clock_mode, const struct vdso_time_data *vd)
{
	struct __kernel_timespec now;

	if (likely(clock_mode == VDSO_CLOCKMODE_COUNTER))
		return hosted_vdso_counter(vd);
	/* The kernel's clock there counts the nanoseconds of this very clock (kernel/time.c). */
	if (clock_mode == VDSO_CLOCKMODE_HOST && !hosted_vdso_host_clock(vd, CLOCK_MONOTONIC, &now))
		return now.tv_sec * NSEC_PER_SEC + now.tv_nsec;
	return HOSTED_NO_CYCLES;
}

static __always_inline bool hosted_vdso_cycles_ok(u64 cycles)
{
	return cycles != HOSTED_NO_CYCLES;
}
#define vdso_cycles_ok hosted_vdso_cycles_ok

/*
 * The nanoseconds of a reading. Counters of two processors may differ by a few counts, so a
 * reading can be a little before the one the kernel wrote the page with: the time is then the
 * page's, and never one that went back.
 */
static __always_inline u64 hosted_vdso_calc_ns(const struct vdso_clock *vc, u64 cycles, u64 base)
{
	u64 delta = cycles - vc->cycle_last;

	if (likely(delta <= vc->max_cycles))
		return (delta * vc->mult + base) >> vc->shift;
	if ((s64)delta < 0)
		return base >> vc->shift;
	return mul_u64_u32_add_u64_shr(delta, vc->mult, base, vc->shift);
}
#define vdso_calc_ns hosted_vdso_calc_ns

#endif /* __ASSEMBLY__ */

#endif
