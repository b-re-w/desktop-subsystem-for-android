/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_TIME_DATA_H
#define _ASM_HOSTED_VDSO_TIME_DATA_H

#include <uapi/linux/types.h>

/* What the page of the time holds for this architecture, before the kernel's own part. */
struct arch_vdso_time_data {
	/*
	 * How many bytes before the first page of [vvar] the host's own function for the time is,
	 * in every process (mm/host.c): on a host whose kernel runs the guest's code itself. 0
	 * where there is none, and on the page of a time namespace.
	 */
	__u64 host_clock;
	/*
	 * x86-64: what the processor says beside its counter (TSC_AUX) above HOSTED_COUNTER_LAG,
	 * while the counter and that lag together are as near the one the kernel reads as `slack`
	 * says. A processor that the host has not looked at since the computer slept says something
	 * else.
	 */
	__u32 epoch;
	/*
	 * How many counts a program waits after a reading before it goes on with it (counter_slack
	 * in asm/host_table.h).
	 */
	__u32 slack;
};

#endif
