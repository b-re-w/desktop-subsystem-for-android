/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's time and its timers, in place of i386/tsc.c and i386/rtclock_native.c.
 *
 * The kernel counts time in nanoseconds since its start. It reads them from the processor's counter
 * where the host vouches for that, and asks the host otherwise. There is one unit: where the rest of
 * the kernel reads the counter to see how long something takes (rdtsc64()), it gets nanoseconds too,
 * so that no wait goes wrong when the counter rests.
 *
 * Nothing measures the counter. The host says how often it counts and when it may not be used, with
 * an interrupt for the first processor.
 */
#include <mach/mach_types.h>
#include <kern/assert.h>
#include <kern/cpu_number.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/timer_queue.h>
#include <i386/cpu_data.h>
#include <i386/cpuid.h>
#include <i386/lapic.h>
#include <i386/machine_routines.h>
#include <i386/pal_routines.h>
#include <i386/proc_reg.h>
#include <i386/rtclock_protos.h>
#include <i386/tsc.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_door.h>

/* What pal_rtc_nanotime_info.spare1 says: the time is the host's clock, not the counter's. */
#define FROM_HOST       1

/* A timer that is due already goes off after this. The host takes 0 for no timer. */
#define SOONEST         1000ull

#define ONE_TO_ONE      (1ull << 32)

/* What the rest of the kernel asks of the counter, whose ticks are nanoseconds. */
uint64_t        busFCvtt2n = ONE_TO_ONE;
uint64_t        busFCvtn2t = ONE_TO_ONE;
uint64_t        tscFCvtt2n = ONE_TO_ONE;
uint64_t        tscFCvtn2t = ONE_TO_ONE;
uint64_t        tscGranularity = 1;
uint64_t        bus2tsc = ONE_TO_ONE;
uint64_t        tscFreq;
uint64_t        busFreq;
uint32_t        flex_ratio;
uint32_t        flex_ratio_min;
uint32_t        flex_ratio_max;
uint64_t        tsc_at_boot;

static bool
counter_may_be_used(void)
{
	return hosted_table->counter_frequency != 0 &&
	       (hosted_table->counter_state() & HOSTED_COUNTER_RESTS) == 0;
}

/*
 * What a program's process reads the counter with: the number of the time since the computer last slept, and
 * how many counts it may be behind the kernel's after what its processor says of that (host_table.h).
 */
static volatile uint32_t counter_epoch;
static uint32_t counter_slack;

/* What the counter reads as where nothing says how it goes with the kernel's. No counter gets there. */
#define UNKNOWN         (~0ull)

/* The counter, read after everything before it and before everything behind it. */
static uint64_t
counter_here(void)
{
	uint32_t low, high;

	__asm__ volatile ("lfence; rdtsc; lfence" : "=a" (low), "=d" (high) : : "memory");
	return (uint64_t)high << 32 | low;
}

/*
 * The same in a compartment, whose processor has a counter of its own. One instruction reads that and what
 * the host wrote for the processor (TSC_AUX): the number of the time, and by how much its counter is behind.
 * The reading is given once the counts it may still be wrong by went by, so nobody who reads after this one
 * reads an earlier time.
 */
static uint64_t
counter_inside(void)
{
	uint32_t low, high, beside;
	uint64_t count;

	__asm__ volatile ("rdtscp; lfence" : "=a" (low), "=d" (high), "=c" (beside) : : "memory");
	if ((beside & ~HOSTED_COUNTER_LAG) != counter_epoch) {
		return UNKNOWN;
	}
	count = (uint64_t)high << 32 | low;
	do {
		__asm__ volatile ("rdtsc; lfence" : "=a" (low), "=d" (high) : : "memory");
	} while (((uint64_t)high << 32 | low) - count < counter_slack);
	return count + ((uint64_t)(beside & HOSTED_COUNTER_LAG) << HOSTED_COUNTER_LAG_GRAIN);
}

/*
 * The code may leave the compartment between the look at where it is and the reading. The host's process
 * has no such word of the host's for its processor, so the reading there is unknown or its own look says so.
 */
static uint64_t
counter(void)
{
	for (;;) {
		uint64_t count;

		if (!hosted_is_inside()) {
			return counter_here();
		}
		count = counter_inside();
		if (hosted_is_inside()) {
			if (count != UNKNOWN) {
				return count;
			}
			hosted_counter_unknown();
		}
	}
}

uint64_t
_rtc_nanotime_read(pal_rtc_nanotime_t *info)
{
	for (;;) {
		uint32_t generation = __atomic_load_n(&info->generation, __ATOMIC_ACQUIRE);
		uint64_t from, base, now;

		if (generation == 0) {
			__builtin_ia32_pause();
			continue;
		}
		from = info->tsc_base;
		base = info->ns_base;
		if (info->spare1 == FROM_HOST) {
			now = base + (hosted_table->clock() - from);
		} else {
			const uint64_t count = counter();
			/* One that is a little behind may not be at the beginning yet. */
			const uint64_t ticks = ((int64_t)(count - from) < 0 ? 0 : count - from) << info->shift;

			now = base + (uint64_t)(((unsigned __int128)ticks * info->scale) >> 32);
		}
		__atomic_thread_fence(__ATOMIC_ACQUIRE);
		if (__atomic_load_n(&info->generation, __ATOMIC_RELAXED) == generation) {
			return now;
		}
	}
}

uint64_t
hosted_time(void)
{
	return _rtc_nanotime_read(&pal_rtc_nanotime_info);
}

uint64_t
hosted_wall_clock(void)
{
	return hosted_table->wall_clock();
}

uint64_t
ml_get_timebase(void)
{
	return hosted_time();
}

/* Goes on from `now` with the counter, or with the host's clock. One processor does this at a time. */
static void
go_on(uint64_t now, bool with_counter)
{
	pal_rtc_nanotime_t *info = &pal_rtc_nanotime_info;
	uint32_t generation = info->generation;

	__atomic_store_n(&info->generation, 0, __ATOMIC_RELAXED);
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
	info->spare1 = with_counter ? 0 : FROM_HOST;
	if (with_counter) {
		counter_epoch = (uint32_t)hosted_table->counter_state();
		counter_slack = (uint32_t)hosted_table->counter_slack;
	}
	info->ns_base = now;
	info->tsc_base = with_counter ? counter() : hosted_table->clock();
	generation++;
	__atomic_store_n(&info->generation, generation == 0 ? 1 : generation, __ATOMIC_RELEASE);
}

void
hosted_time_changed(void)
{
	bool with_counter = counter_may_be_used();

	assert(cpu_number() == boot_cpu_id && !ml_get_interrupts_enabled());

	if (with_counter != (pal_rtc_nanotime_info.spare1 != FROM_HOST)) {
		go_on(hosted_time(), with_counter);
	} else if (with_counter) {
		/* The computer slept, and the counter went on as if it had not. */
		counter_epoch = (uint32_t)hosted_table->counter_state();
	}
	if (hosted_table->counter_frequency != 0) {
		unsigned long state = hosted_table->counter_state();

		/* The host holds the computer's sleep until nobody reads the counter. */
		if (state & HOSTED_COUNTER_RESTS) {
			hosted_table->counter_left(state);
		}
	}
	/* The host's timers go on by themselves, but this processor may have missed its own. */
	timer_resync_deadlines();
}

/* How fast the processor is, in hertz, for programs that ask. 0 where nothing says it. */
static uint64_t
processor_frequency(void)
{
	uint32_t reg[4];

	if (hosted_table->counter_frequency != 0) {
		return hosted_table->counter_frequency;
	}
	do_cpuid(0, reg);
	if (reg[eax] < 0x16) {
		return 0;
	}
	do_cpuid(0x16, reg);
	return (uint64_t)(reg[eax] & 0xffff) * 1000 * 1000;
}

void
tsc_init(void)
{
	pal_rtc_nanotime_t *info = &pal_rtc_nanotime_info;
	uint64_t ticks = hosted_table->counter_frequency;
	uint32_t shift = 0;

	if (ticks != 0) {
		/* The factor has 32 bits, so a slow counter's ticks are doubled until it fits. */
		while (ticks <= SLOW_TSC_THRESHOLD) {
			shift++;
			ticks <<= 1;
		}
		info->scale = (uint32_t)(((uint64_t)NSEC_PER_SEC << 32) / ticks);
		info->shift = shift;
	}
	go_on(0, counter_may_be_used());

	tscFreq = processor_frequency();
	busFreq = NSEC_PER_SEC;
}

void
tsc_get_info(tscInfo_t *info)
{
	*info = (tscInfo_t){
		.busFCvtt2n = busFCvtt2n,
		.busFCvtn2t = busFCvtn2t,
		.tscFreq = tscFreq,
		.tscFCvtt2n = tscFCvtt2n,
		.tscFCvtn2t = tscFCvtn2t,
		.tscGranularity = tscGranularity,
		.bus2tsc = bus2tsc,
		.busFreq = busFreq,
	};
}

static void
timer_configure(void)
{
}

/*
 * In a compartment the processor asks for its timer by a word of the kernel's memory: the time on the counter,
 * or 1 for no timer. The host looks at it by the time in the first word, so a later one needs nothing else.
 * False when the host has to be asked.
 */
static bool
asked_by_word(uint64_t due)
{
	volatile unsigned long *asks = hosted_table->timer_asks;

	if (asks == NULL || !hosted_is_inside()) {
		return false;
	}
	asks[HOSTED_ASKS_FIRST + cpu_number()] = due;
	/* The host writes the first word and then reads this one. */
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
	return due == 1 || due >= asks[0];
}

/* The counter `nanoseconds` from now, or 0 when it says nothing of that time. */
static uint64_t
due_by_counter(uint64_t nanoseconds)
{
	if (pal_rtc_nanotime_info.spare1 == FROM_HOST || nanoseconds > 3600 * NSEC_PER_SEC ||
	    !hosted_is_inside()) {
		return 0;
	}
	return counter() + nanoseconds / NSEC_PER_SEC * hosted_table->counter_frequency +
	       nanoseconds % NSEC_PER_SEC * hosted_table->counter_frequency / NSEC_PER_SEC;
}

void
hosted_timer_off(void)
{
	if (!asked_by_word(1)) {
		hosted_table->timer(0);
	}
}

/* Has the processor's timer go off at `deadline`, or never for 0. Returns when it will. */
static uint64_t
timer_set(uint64_t deadline, uint64_t now)
{
	uint64_t left, due;

	if (deadline == 0) {
		hosted_timer_off();
		return 0;
	}
	left = deadline > now ? MAX(deadline - now, SOONEST) : SOONEST;
	due = due_by_counter(left);
	if (due == 0 || !asked_by_word(due)) {
		hosted_table->timer(left);
	}
	return now + left;
}

static rtc_timer_t host_timer = {
	.rtc_config = timer_configure,
	.rtc_set = timer_set,
};
rtc_timer_t *rtc_timer = &host_timer;

void
rtc_timer_init(void)
{
	lapic_set_timer_func(rtclock_intr);
}
