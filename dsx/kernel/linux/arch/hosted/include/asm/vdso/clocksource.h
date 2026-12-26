/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_VDSO_CLOCKSOURCE_H
#define _ASM_HOSTED_VDSO_CLOCKSOURCE_H

/*
 * What a program reads the time from without the kernel, beside VDSO_CLOCKMODE_NONE, where it
 * makes the system call: the processor's own counter (the time stamp counter, or ARM64's virtual
 * counter), or the host's monotonic clock by the host's own function for it.
 */
#define VDSO_ARCH_CLOCKMODES	\
	VDSO_CLOCKMODE_COUNTER,	\
	VDSO_CLOCKMODE_HOST

#endif
