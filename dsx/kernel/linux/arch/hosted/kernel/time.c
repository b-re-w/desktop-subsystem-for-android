// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Time: the kernel's clock, its timer and its delays all come from the host's clock.
 */

#include <linux/clockchips.h>
#include <linux/clocksource.h>
#include <linux/cpumask.h>
#include <linux/delay.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/math64.h>
#include <linux/time.h>

#include <asm/host.h>
#include <asm/processor.h>

/* The clock counts nanoseconds, so it runs at one tick a nanosecond. */
static u64 hosted_clock_read(struct clocksource *clock)
{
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
 * The timer goes off once, when the kernel asks. Nothing ticks by itself, so a kernel with
 * nothing to do asks for nothing and the host process sleeps.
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

static struct clock_event_device hosted_timer = {
	.name			= "host",
	.features		= CLOCK_EVT_FEAT_ONESHOT,
	.rating			= 300,
	.set_next_event		= hosted_timer_next,
	.set_state_shutdown	= hosted_timer_off,
};

void hosted_timer_interrupt(void)
{
	hosted_timer.event_handler(&hosted_timer);
}

void __init time_init(void)
{
	/*
	 * A delay is measured on the clock (__delay below), in nanoseconds, so one "loop" is
	 * one nanosecond and there is nothing to calibrate.
	 */
	lpj_fine = NSEC_PER_SEC / HZ;

	clocksource_register_hz(&hosted_clock, NSEC_PER_SEC);

	hosted_timer.cpumask = cpumask_of(0);
	clockevents_config_and_register(&hosted_timer, NSEC_PER_SEC, 1000, LONG_MAX);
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
