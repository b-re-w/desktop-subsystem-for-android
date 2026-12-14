// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Time: the kernel's clock and timer come from the host, and a delay is a counted loop.
 */

#include <linux/delay.h>
#include <linux/init.h>
#include <linux/jiffies.h>
#include <linux/math64.h>
#include <linux/time.h>

#include <asm/host.h>
#include <asm/processor.h>

void __init time_init(void)
{
	hosted_not_yet("time_init");
}

void __delay(unsigned long loops)
{
	while (loops--)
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
