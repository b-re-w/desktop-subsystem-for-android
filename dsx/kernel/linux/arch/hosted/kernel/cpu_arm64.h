/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_CPU_ARM64_H
#define _HOSTED_CPU_ARM64_H

/*
 * The ID registers of the host's ARM64 processor (cpu_arm64.c), by their place in the ID space:
 * CRm * 8 + op2, with op0 3, op1 0 and CRn 0.
 */
#define HOSTED_IDS		64
#define HOSTED_MIDR		0
#define HOSTED_MPIDR		5
#define HOSTED_REVIDR		6
#define HOSTED_ID_AA64PFR0	32
#define HOSTED_ID_AA64PFR1	33
#define HOSTED_ID_AA64ZFR0	36
#define HOSTED_ID_AA64DFR0	40
#define HOSTED_ID_AA64ISAR0	48
#define HOSTED_ID_AA64ISAR1	49
#define HOSTED_ID_AA64ISAR2	50
#define HOSTED_ID_AA64ISAR3	51
#define HOSTED_ID_AA64MMFR0	56
#define HOSTED_ID_AA64MMFR1	57
#define HOSTED_ID_AA64MMFR2	58

/* The register at `place` as the processor has it. */
unsigned long hosted_id(unsigned int place);
/* The register at `place` as a program reads it: the fields ARM64's Linux shows. */
unsigned long hosted_id_shown(unsigned int place);
/* The length of SVE's vectors every guest thread has, in bytes; 0 when they have no SVE. */
unsigned int hosted_sve_vl(void);
/* Calls `show` with each name /proc/cpuinfo gives what the processor has, in order. */
void hosted_show_hwcaps(void (*show)(const char *name, void *to), void *to);

#endif
