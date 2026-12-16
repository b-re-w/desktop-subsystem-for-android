/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PERF_EVENT_H
#define _ASM_HOSTED_PERF_EVENT_H

/*
 * The processor's own counters are the host's. What is counted here are the kernel's events and
 * the probes in programs.
 */

/*
 * Where the kernel's own code is, for an event it raises itself: enough to name the functions
 * that led there. `registers` is all zeros, so it is not taken for a guest process's.
 */
#define perf_arch_fetch_caller_regs(registers, address)				\
do {										\
	(registers)->ip = (address);						\
	(registers)->bp = (unsigned long)__builtin_frame_address(0);		\
	(registers)->sp = (registers)->bp;					\
} while (0)

struct pt_regs;
/* A guest process's code that an interrupt broke off has not handed its registers over yet. */
unsigned long hosted_perf_ip(struct pt_regs *regs);
#define perf_arch_instruction_pointer(regs)	hosted_perf_ip(regs)
#define perf_arch_misc_flags(regs)						\
	(user_mode(regs) ? PERF_RECORD_MISC_USER : PERF_RECORD_MISC_KERNEL)

#endif
