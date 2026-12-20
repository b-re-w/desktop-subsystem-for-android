// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What the host's ARM64 processor is, as its ID registers say: what a program learns of it from
 * AT_HWCAP and AT_HWCAP2, from /proc/cpuinfo, and from reading an ID register itself, which ARM64's
 * Linux lets a program do. The guest sees the host's own processor.
 *
 * A program of the host cannot read the ID registers on every host (Windows and macOS stop it), so
 * the host reads them its own way and gives them to the kernel (processor_ids). A program is shown
 * the fields ARM64's Linux shows its programs, of what the compartments run: SME, its ZA and ZT
 * state and FPMR, memory tagging and branch target identification need state the compartments
 * do not keep for a thread, so a program does not see them, and does not use them. SVE is shown
 * where the compartments give it (guest_vector_length), with the one vector length they give.
 */

#include <linux/bits.h>
#include <linux/cache.h>
#include <linux/compiler.h>
#include <linux/hw_breakpoint.h>
#include <linux/init.h>
#include <linux/kernel.h>
#include <linux/ptrace.h>
#include <linux/string.h>
#include <linux/types.h>

#include <asm/elf.h>
#include <asm/host.h>
#include <asm/hw_breakpoint.h>
#include <asm/hwcap.h>
#include <asm/processor.h>
#include <asm/sigcontext.h>

#include "cpu_arm64.h"

/* The 64 registers of the ID space, at CRm * 8 + op2, as the host gave them. */
static unsigned long ids[HOSTED_IDS];
static bool ids_read;

unsigned long hosted_id(unsigned int place)
{
	/* Every processor reads the same values, so two that read them at once do no harm. */
	if (!smp_load_acquire(&ids_read)) {
		hosted_host->processor_ids(ids);
		smp_store_release(&ids_read, true);
	}
	return place < HOSTED_IDS ? ids[place] : 0;
}

/* A field of four bits, which ARM64 counts with a sign or without. */
static long field(unsigned long value, unsigned int shift, bool is_signed)
{
	unsigned long bits = (value >> shift) & 0xf;

	return is_signed ? (long)(bits ^ 8) - 8 : (long)bits;
}

#define ON_SVE	1
#define SIGNED	2

/* The length of SVE's vectors that every guest thread has, in bytes; 0 without SVE. */
static unsigned int sve_vl __ro_after_init;

unsigned int hosted_sve_vl(void)
{
	return sve_vl;
}

/*
 * What a program is told the processor has, in the order of the bits of AT_HWCAP, AT_HWCAP2 and
 * then AT_HWCAP3, with the name /proc/cpuinfo gives each: the field of an ID register that says so,
 * and the least value it has then.
 */
static const struct hosted_cap {
	const char *name;
	u8 word;
	u8 bit;
	u8 place;
	u8 shift;
	s8 least;
	u8 how;
} caps[] = {
	{ "fp",		0, 0,  HOSTED_ID_AA64PFR0,  16, 0, SIGNED },
	{ "asimd",	0, 1,  HOSTED_ID_AA64PFR0,  20, 0, SIGNED },
	{ "aes",	0, 3,  HOSTED_ID_AA64ISAR0, 4,  1 },
	{ "pmull",	0, 4,  HOSTED_ID_AA64ISAR0, 4,  2 },
	{ "sha1",	0, 5,  HOSTED_ID_AA64ISAR0, 8,  1 },
	{ "sha2",	0, 6,  HOSTED_ID_AA64ISAR0, 12, 1 },
	{ "crc32",	0, 7,  HOSTED_ID_AA64ISAR0, 16, 1 },
	{ "atomics",	0, 8,  HOSTED_ID_AA64ISAR0, 20, 2 },
	{ "fphp",	0, 9,  HOSTED_ID_AA64PFR0,  16, 1, SIGNED },
	{ "asimdhp",	0, 10, HOSTED_ID_AA64PFR0,  20, 1, SIGNED },
	{ "asimdrdm",	0, 12, HOSTED_ID_AA64ISAR0, 28, 1 },
	{ "jscvt",	0, 13, HOSTED_ID_AA64ISAR1, 12, 1 },
	{ "fcma",	0, 14, HOSTED_ID_AA64ISAR1, 16, 1 },
	{ "lrcpc",	0, 15, HOSTED_ID_AA64ISAR1, 20, 1 },
	{ "dcpop",	0, 16, HOSTED_ID_AA64ISAR1, 0,  1 },
	{ "sha3",	0, 17, HOSTED_ID_AA64ISAR0, 32, 1 },
	{ "sm3",	0, 18, HOSTED_ID_AA64ISAR0, 36, 1 },
	{ "sm4",	0, 19, HOSTED_ID_AA64ISAR0, 40, 1 },
	{ "asimddp",	0, 20, HOSTED_ID_AA64ISAR0, 44, 1 },
	{ "sha512",	0, 21, HOSTED_ID_AA64ISAR0, 12, 2 },
	{ "sve",	0, 22, HOSTED_ID_AA64PFR0,  32, 1 },
	{ "asimdfhm",	0, 23, HOSTED_ID_AA64ISAR0, 48, 1 },
	{ "dit",	0, 24, HOSTED_ID_AA64PFR0,  48, 1 },
	{ "uscat",	0, 25, HOSTED_ID_AA64MMFR2, 32, 1 },
	{ "ilrcpc",	0, 26, HOSTED_ID_AA64ISAR1, 20, 2 },
	{ "flagm",	0, 27, HOSTED_ID_AA64ISAR0, 52, 1 },
	{ "ssbs",	0, 28, HOSTED_ID_AA64PFR1,  4,  2 },
	{ "sb",		0, 29, HOSTED_ID_AA64ISAR1, 36, 1 },
	{ "paca",	0, 30, HOSTED_ID_AA64ISAR1, 4,  1 },
	{ "paca",	0, 30, HOSTED_ID_AA64ISAR1, 8,  1 },
	{ "pacg",	0, 31, HOSTED_ID_AA64ISAR1, 24, 1 },
	{ "pacg",	0, 31, HOSTED_ID_AA64ISAR1, 28, 1 },
	{ "dcpodp",	1, 0,  HOSTED_ID_AA64ISAR1, 0,  2 },
	{ "sve2",	1, 1,  HOSTED_ID_AA64ZFR0,  0,  1, ON_SVE },
	{ "sveaes",	1, 2,  HOSTED_ID_AA64ZFR0,  4,  1, ON_SVE },
	{ "svepmull",	1, 3,  HOSTED_ID_AA64ZFR0,  4,  2, ON_SVE },
	{ "svebitperm",	1, 4,  HOSTED_ID_AA64ZFR0,  16, 1, ON_SVE },
	{ "svesha3",	1, 5,  HOSTED_ID_AA64ZFR0,  32, 1, ON_SVE },
	{ "svesm4",	1, 6,  HOSTED_ID_AA64ZFR0,  40, 1, ON_SVE },
	{ "flagm2",	1, 7,  HOSTED_ID_AA64ISAR0, 52, 2 },
	{ "frint",	1, 8,  HOSTED_ID_AA64ISAR1, 32, 1 },
	{ "svei8mm",	1, 9,  HOSTED_ID_AA64ZFR0,  44, 1, ON_SVE },
	{ "svef32mm",	1, 10, HOSTED_ID_AA64ZFR0,  52, 1, ON_SVE },
	{ "svef64mm",	1, 11, HOSTED_ID_AA64ZFR0,  56, 1, ON_SVE },
	{ "svebf16",	1, 12, HOSTED_ID_AA64ZFR0,  20, 1, ON_SVE },
	{ "i8mm",	1, 13, HOSTED_ID_AA64ISAR1, 52, 1 },
	{ "bf16",	1, 14, HOSTED_ID_AA64ISAR1, 44, 1 },
	{ "dgh",	1, 15, HOSTED_ID_AA64ISAR1, 48, 1 },
	{ "rng",	1, 16, HOSTED_ID_AA64ISAR0, 60, 1 },
	{ "ecv",	1, 19, HOSTED_ID_AA64MMFR0, 60, 1 },
	{ "afp",	1, 20, HOSTED_ID_AA64MMFR1, 44, 1 },
	{ "rpres",	1, 21, HOSTED_ID_AA64ISAR2, 4,  1 },
	{ "wfxt",	1, 31, HOSTED_ID_AA64ISAR2, 0,  2 },
	{ "ebf16",	1, 32, HOSTED_ID_AA64ISAR1, 44, 2 },
	{ "sveebf16",	1, 33, HOSTED_ID_AA64ZFR0,  20, 2, ON_SVE },
	{ "cssc",	1, 34, HOSTED_ID_AA64ISAR2, 52, 1 },
	{ "rprfm",	1, 35, HOSTED_ID_AA64ISAR2, 48, 1 },
	{ "sve2p1",	1, 36, HOSTED_ID_AA64ZFR0,  0,  2, ON_SVE },
	{ "mops",	1, 43, HOSTED_ID_AA64ISAR2, 16, 1 },
	{ "hbc",	1, 44, HOSTED_ID_AA64ISAR2, 20, 1 },
	{ "lrcpc3",	1, 46, HOSTED_ID_AA64ISAR1, 20, 3 },
	{ "lse128",	1, 47, HOSTED_ID_AA64ISAR0, 20, 3 },
	{ "lsfe",	2, 2,  HOSTED_ID_AA64ISAR3, 16, 1 },
};

/*
 * The fields of each ID register a program is shown, four bits at `shift` each; the others read
 * as 0. A register the list does not name reads as 0 whole, but for MIDR_EL1, REVIDR_EL1 and
 * MPIDR_EL1 below.
 */
#define F(shift)	(0xfUL << (shift))
static const struct {
	u8 place;
	unsigned long shown;
} shown[] = {
	{ HOSTED_ID_AA64PFR0, F(48) | F(32) | F(20) | F(16) },
	{ HOSTED_ID_AA64PFR1, F(4) },
	{ HOSTED_ID_AA64ZFR0, F(56) | F(52) | F(44) | F(40) | F(32) | F(20) | F(16) | F(4) | F(0) },
	{ HOSTED_ID_AA64ISAR0, F(60) | F(52) | F(48) | F(44) | F(40) | F(36) | F(32) | F(28) |
			       F(20) | F(16) | F(12) | F(8) | F(4) },
	{ HOSTED_ID_AA64ISAR1, F(52) | F(48) | F(44) | F(36) | F(32) | F(28) | F(24) | F(20) |
			       F(16) | F(12) | F(8) | F(4) | F(0) },
	{ HOSTED_ID_AA64ISAR2, F(52) | F(48) | F(20) | F(16) | F(12) | F(8) | F(4) | F(0) },
	{ HOSTED_ID_AA64ISAR3, F(16) },
	{ HOSTED_ID_AA64MMFR0, F(60) },
	{ HOSTED_ID_AA64MMFR1, F(44) },
	{ HOSTED_ID_AA64MMFR2, F(32) },
};

/* The debug architecture a program reads, as ARM64's Linux shows it: ARMv8's. */
#define DEBUG_VERSION	0x6UL
/* What ARM64's Linux shows for MPIDR_EL1, which says nothing of where a thread runs. */
#define MPIDR_SHOWN	BIT(31)

unsigned long hosted_id_shown(unsigned int place)
{
	unsigned int at;

	switch (place) {
	case HOSTED_MIDR:
	case HOSTED_REVIDR:
		return hosted_id(place);
	case HOSTED_MPIDR:
		return MPIDR_SHOWN;
	case HOSTED_ID_AA64DFR0:
		return DEBUG_VERSION;
	}
	/*
	 * SVE, and what the processor says of SVE's own instructions, are shown only when the
	 * compartments give it.
	 */
	if (place == HOSTED_ID_AA64ZFR0 && !sve_vl)
		return 0;
	for (at = 0; at < ARRAY_SIZE(shown); at++)
		if (shown[at].place == place) {
			unsigned long value = hosted_id(place) & shown[at].shown;

			if (place == HOSTED_ID_AA64PFR0 && !sve_vl)
				value &= ~F(32);
			return value;
		}
	return 0;
}

static bool has(const struct hosted_cap *cap)
{
	unsigned long value = hosted_id_shown(cap->place);

	if ((cap->how & ON_SVE) && !sve_vl)
		return false;
	return field(value, cap->shift, cap->how & SIGNED) >= cap->least;
}

unsigned long hosted_elf_hwcap __ro_after_init;
unsigned long hosted_elf_hwcap2 __ro_after_init;
unsigned long hosted_elf_hwcap3 __ro_after_init;

/*
 * Before the first program starts. A program may read the ID registers itself as well, which
 * the kernel does for it (hosted_emulate_system), so it is told so (HWCAP_CPUID). SVE is the
 * processor's where the compartments give their threads its vectors, a length the processor
 * can have.
 */
static int __init hosted_hwcaps(void)
{
	unsigned long length = 0;
	unsigned int at;

	if (field(hosted_id(HOSTED_ID_AA64PFR0), 32, false) >= 1)
		length = hosted_host->guest_vector_length();
	if (length && !(length % SVE_VQ_BYTES) && length >= SVE_VL_MIN && length <= SVE_VL_MAX)
		sve_vl = length;
	hosted_elf_hwcap = HWCAP_CPUID;
	for (at = 0; at < ARRAY_SIZE(caps); at++) {
		if (!has(&caps[at]))
			continue;
		if (caps[at].word == 2)
			hosted_elf_hwcap3 |= BIT(caps[at].bit);
		else if (caps[at].word)
			hosted_elf_hwcap2 |= BIT(caps[at].bit);
		else
			hosted_elf_hwcap |= BIT(caps[at].bit);
	}
	return 0;
}
core_initcall(hosted_hwcaps);

/* The names of what the processor has, in the order of their bits, for /proc/cpuinfo. */
void hosted_show_hwcaps(void (*show)(const char *name, void *to), void *to)
{
	const char *last = NULL;
	unsigned int at;

	for (at = 0; at < ARRAY_SIZE(caps); at++) {
		unsigned long word = caps[at].word == 2 ? hosted_elf_hwcap3 :
				     caps[at].word ? hosted_elf_hwcap2 : hosted_elf_hwcap;

		/* cpuid's bit comes right before asimdrdm's. */
		if (!caps[at].word && caps[at].bit == 12)
			show("cpuid", to);
		/* A name that two fields can give is said once. */
		if (!(word & BIT(caps[at].bit)) || (last && !strcmp(caps[at].name, last)))
			continue;
		show(caps[at].name, to);
		last = caps[at].name;
	}
}

/*
 * The fields of ESR's syndrome for a trapped system register instruction: op0, op2, op1, CRn,
 * the register Rt, CRm, and whether it reads.
 */
#define ISS_OP0(esr)		(((esr) >> 20) & 0x3)
#define ISS_OP2(esr)		(((esr) >> 17) & 0x7)
#define ISS_OP1(esr)		(((esr) >> 14) & 0x7)
#define ISS_CRN(esr)		(((esr) >> 10) & 0xf)
#define ISS_RT(esr)		(((esr) >> 5) & 0x1f)
#define ISS_CRM(esr)		(((esr) >> 1) & 0xf)
#define ISS_READ(esr)		((esr) & 0x1)

/* The register that reads as 0 and takes no write. */
#define XZR	31

bool hosted_emulate_system(struct pt_regs *regs, unsigned long esr)
{
	unsigned int crm = ISS_CRM(esr);

	/* Only a read of the ID space (op0 3, op1 0, CRn 0, CRm 0 to 7), as ARM64's Linux. */
	if (!ISS_READ(esr) || ISS_OP0(esr) != 3 || ISS_OP1(esr) != 0 || ISS_CRN(esr) != 0 ||
	    crm > 7)
		return false;
	if (ISS_RT(esr) != XZR)
		regs->regs[ISS_RT(esr)] = hosted_id_shown(crm * 8 + ISS_OP2(esr));
	regs->pc += 4;
	current->thread.changed = true;
	return true;
}

/*
 * How many breakpoints and watchpoints the processor has for a program: ID_AA64DFR0_EL1's BRPs
 * and WRPs, one less than the count each. A processor whose debug architecture the host could
 * not read has none.
 */
int hw_breakpoint_slots(int type)
{
	unsigned long dfr0 = hosted_id(HOSTED_ID_AA64DFR0);
	int count;

	if (!(dfr0 & 0xf))
		return 0;
	if (type == TYPE_INST)
		count = ((dfr0 >> 12) & 0xf) + 1;
	else
		count = ((dfr0 >> 20) & 0xf) + 1;
	return min(count, type == TYPE_INST ? HOSTED_BREAKPOINTS_MOST : HOSTED_WATCHPOINTS_MOST);
}
