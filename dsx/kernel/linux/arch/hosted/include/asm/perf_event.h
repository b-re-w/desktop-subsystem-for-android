/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PERF_EVENT_H
#define _ASM_HOSTED_PERF_EVENT_H

/*
 * The processor's own counters are the host's. What is counted here are the kernel's events and
 * the probes in programs.
 */

/*
 * Where the kernel's own code is, for an event it raises itself: enough to name the functions
 * that led there, and that they are not a guest process's.
 */
#define perf_arch_fetch_caller_regs(registers, address)				\
	hosted_caller_regs((registers), (address),				\
			   (unsigned long)__builtin_frame_address(0))

struct pt_regs;
/* A guest process's code that an interrupt broke off has not handed its registers over yet. */
unsigned long hosted_perf_ip(struct pt_regs *regs);
#define perf_arch_instruction_pointer(regs)	hosted_perf_ip(regs)
#define perf_arch_misc_flags(regs)						\
	(user_mode(regs) ? PERF_RECORD_MISC_USER : PERF_RECORD_MISC_KERNEL)

/*
 * The registers a BPF program of an event reads are those a program of the host processor's
 * Linux knows (bpf_user_pt_regs_t). On ARM64 they are struct user_pt_regs, which struct pt_regs
 * begins with (asm/ptrace_arm64.h); on x86-64 they are struct pt_regs itself, as the kernel has
 * them without this.
 */
#ifdef CONFIG_HOSTED_ARM64
#define perf_arch_bpf_user_pt_regs(regs)	(&(regs)->user_regs)
#endif

#endif
