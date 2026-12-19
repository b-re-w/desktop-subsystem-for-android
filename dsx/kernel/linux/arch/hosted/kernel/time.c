// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Time: the kernel's clock, its timer and its delays all come from the host's clock.
 *
 * The kernel's monotonic clock reads what the host's monotonic clock reads, from the first
 * moment on: where the host's kernel answers a guest process's clock_gettime itself (a Linux
 * host), and the process then waits on a deadline of this kernel's, the two clocks must agree to
 * the nanosecond, or a later reading could come out earlier. Timekeeping starts on the host's
 * clock (clocksource_default_clock), from a reading taken with the time of day
 * (read_persistent_wall_and_boot_offset), and that very reading is where the clock begins
 * counting.
 */

#include <linux/clockchips.h>
#include <linux/clocksource.h>
#include <linux/cpumask.h>
#include <linux/delay.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/math64.h>
#include <linux/percpu.h>
#include <linux/time.h>
#include <linux/timekeeping.h>

#include <asm/host.h>
#include <asm/processor.h>

/*
 * The reading the time of day was taken with, until timekeeping starts from it: the first read
 * of the clock is then that reading itself, so the monotonic clock begins exactly where the
 * host's stood. 0 once taken.
 */
static u64 first_reading;

/* The clock counts nanoseconds, so it runs at one tick a nanosecond. */
static u64 hosted_clock_read(struct clocksource *clock)
{
	u64 first = READ_ONCE(first_reading);

	if (unlikely(first)) {
		WRITE_ONCE(first_reading, 0);
		return first;
	}
	return hosted_host->clock();
}

static struct clocksource hosted_clock = {
	.name	= "host",
	.rating	= 300,
	.read	= hosted_clock_read,
	.mask	= CLOCKSOURCE_MASK(64),
	.flags	= CLOCK_SOURCE_IS_CONTINUOUS,
};

/*
 * Each processor has its timer, which goes off once, when that processor asks. Nothing ticks
 * by itself, so a kernel with nothing to do asks for nothing and the host process sleeps.
 */
static int hosted_timer_next(unsigned long nanoseconds, struct clock_event_device *timer)
{
	hosted_host->timer(nanoseconds);
	return 0;
}

static int hosted_timer_off(struct clock_event_device *timer)
{
	hosted_host->timer(0);
	return 0;
}

static DEFINE_PER_CPU(struct clock_event_device, hosted_timer);

void hosted_timer_interrupt(void)
{
	struct clock_event_device *timer = this_cpu_ptr(&hosted_timer);

	timer->event_handler(timer);
}

/* Called on processor `cpu` itself: the host's timer is the calling processor's. */
void hosted_timer_start(unsigned int cpu)
{
	struct clock_event_device *timer = per_cpu_ptr(&hosted_timer, cpu);

	timer->name = "host";
	timer->features = CLOCK_EVT_FEAT_ONESHOT;
	timer->rating = 300;
	timer->set_next_event = hosted_timer_next;
	timer->set_state_shutdown = hosted_timer_off;
	timer->cpumask = cpumask_of(cpu);
	clockevents_config_and_register(timer, NSEC_PER_SEC, 1000, LONG_MAX);
}

/*
 * The time of day the kernel begins with. A guest process compares it with the times of the
 * host's files, and with what certificates say.
 */
void read_persistent_clock64(struct timespec64 *now)
{
	*now = ns_to_timespec64(hosted_host->wall_clock());
}

/*
 * The time of day, and the monotonic clock as the host's reads at the same moment: the
 * kernel's monotonic clock is set to that reading, and timekeeping counts from it.
 */
void __init read_persistent_wall_and_boot_offset(struct timespec64 *wall_time,
						 struct timespec64 *boot_offset)
{
	u64 now = hosted_host->clock();

	read_persistent_clock64(wall_time);
	*boot_offset = ns_to_timespec64(now);
	WRITE_ONCE(first_reading, now);
}

/* Timekeeping runs on the host's clock from its start, not on jiffies first. */
struct clocksource * __init clocksource_default_clock(void)
{
	__clocksource_update_freq_hz(&hosted_clock, NSEC_PER_SEC);
	return &hosted_clock;
}

void __init time_init(void)
{
	/*
	 * A delay is measured on the clock (__delay below), in nanoseconds, so one "loop" is
	 * one nanosecond and there is nothing to calibrate.
	 */
	lpj_fine = NSEC_PER_SEC / HZ;

	clocksource_register_hz(&hosted_clock, NSEC_PER_SEC);

	hosted_timer_start(0);
}

/* Waits that many nanoseconds, by the host's clock. */
void __delay(unsigned long loops)
{
	unsigned long until = hosted_host->clock() + loops;

	while ((long)(hosted_host->clock() - until) < 0)
		cpu_relax();
}

/* xloops is the delay in units of 2^-32 seconds times HZ-less loops, as the kernel scales it. */
void __const_udelay(unsigned long xloops)
{
	__delay(mul_u64_u64_shr(xloops, (u64)loops_per_jiffy * HZ, 32));
}

void __udelay(unsigned long microseconds)
{
	__const_udelay(microseconds * 0x10c7UL);
}
