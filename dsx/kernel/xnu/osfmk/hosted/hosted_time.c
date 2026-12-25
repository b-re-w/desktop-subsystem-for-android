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

/* The counter, read after everything before it and before everything behind it. */
static uint64_t
counter(void)
{
	uint32_t low, high;

	__asm__ volatile ("lfence; rdtsc; lfence" : "=a" (low), "=d" (high) : : "memory");
	return (uint64_t)high << 32 | low;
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
			uint64_t ticks = (counter() - from) << info->shift;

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

/* Has the processor's timer go off at `deadline`, or never for 0. Returns when it will. */
static uint64_t
timer_set(uint64_t deadline, uint64_t now)
{
	uint64_t left;

	if (deadline == 0) {
		hosted_table->timer(0);
		return 0;
	}
	left = deadline > now ? MAX(deadline - now, SOONEST) : SOONEST;
	hosted_table->timer(left);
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
