/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_SIGNAL_H
#define _ASM_HOSTED_SIGNAL_H

/*
 * The signal set and struct sigaction of the host processor's programs: 64 signals in one word,
 * and a restorer the C library may give. x86-64's user headers leave the kernel's signal set to
 * the kernel; ARM64's are the common ones, which have it already.
 */
#if !defined(__ASSEMBLER__) && !defined(CONFIG_HOSTED_ARM64)
#define _NSIG		64
#define _NSIG_BPW	64
#define _NSIG_WORDS	(_NSIG / _NSIG_BPW)

typedef unsigned long old_sigset_t;

typedef struct {
	unsigned long sig[_NSIG_WORDS];
} sigset_t;
#endif

#include <uapi/asm/signal.h>

#ifndef __ASSEMBLER__
#define __ARCH_HAS_SA_RESTORER
#include <uapi/asm/sigcontext.h>
#endif /* __ASSEMBLER__ */

#endif
