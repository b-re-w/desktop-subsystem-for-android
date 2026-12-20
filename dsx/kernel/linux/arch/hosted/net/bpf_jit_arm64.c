// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * BPF's programs as ARM64 code.
 *
 * Each register of BPF is one of the processor's, chosen so that a call of the kernel's own
 * functions finds the arguments where C has them (x0 to x4) and gets back the registers a call
 * must keep (x19 and up). x15 and x18 are never used: the kernel keeps x15 for the address an
 * interrupt of its code returns to, and the host's system keeps x18.
 *
 * Every instruction of BPF becomes the same instructions however far the code is placed and
 * whatever its constants are, so the program is measured once and written the second time at
 * the same length: a constant is always written whole, and a jump holds its distance.
 */

#include <linux/bpf.h>
#include <linux/filter.h>
#include <linux/kernel.h>
#include <linux/uaccess.h>

#include "bpf_jit.h"

/* The processor's registers: 31 is the stack pointer or the zero register, by instruction. */
enum native {
	X0, X1, X2, X3, X4, X5, X6, X7, X8, X9, X10, X11, X12, X13,
	X19 = 19, X20, X21, X22, X25 = 25, X26, X29 = 29, X30, SP = 31, ZR = 31,
};

/* These hold nothing of BPF's between one instruction and the next. */
#define SPARE	X10
#define SPARE2	X11
#define SPARE3	X12
#define SPARE4	X13
/* How many programs jumped to one another in place of returning. */
#define TAIL_CALLS	X26

static const u8 native_of[] = {
	[BPF_REG_0]	= X7,
	[BPF_REG_1]	= X0,
	[BPF_REG_2]	= X1,
	[BPF_REG_3]	= X2,
	[BPF_REG_4]	= X3,
	[BPF_REG_5]	= X4,
	[BPF_REG_6]	= X19,
	[BPF_REG_7]	= X20,
	[BPF_REG_8]	= X21,
	[BPF_REG_9]	= X22,
	[BPF_REG_FP]	= X25,
	[BPF_REG_AX]	= X9,
};

/* The conditions of the processor's branches. */
#define CC_EQ	0x0
#define CC_NE	0x1
#define CC_HS	0x2
#define CC_LO	0x3
#define CC_HI	0x8
#define CC_LS	0x9
#define CC_GE	0xa
#define CC_LT	0xb
#define CC_GT	0xc
#define CC_LE	0xd

#define INSN	4

static void put(struct jit *jit, u32 insn)
{
	if (jit->out)
		*(__le32 *)(jit->out + jit->at) = cpu_to_le32(insn);
	jit->at += INSN;
}

/* The size bit of an instruction: 64 bits (wide) or 32. */
static u32 sf(bool wide)
{
	return wide ? BIT(31) : 0;
}

/* An instruction on registers: `base` | Rm << 16 | Rn << 5 | Rd. */
static void op3(struct jit *jit, bool wide, u32 base, u8 d, u8 n, u8 m)
{
	put(jit, base | sf(wide) | m << 16 | n << 5 | d);
}

#define ADD_REG		0x0b000000U
#define SUB_REG		0x4b000000U
#define SUBS_REG	0x6b000000U
#define AND_REG		0x0a000000U
#define ORR_REG		0x2a000000U
#define EOR_REG		0x4a000000U
#define ANDS_REG	0x6a000000U
#define UDIV		0x1ac00800U
#define SDIV		0x1ac00c00U
#define LSLV		0x1ac02000U
#define LSRV		0x1ac02400U
#define ASRV		0x1ac02800U

static void mov(struct jit *jit, bool wide, u8 to, u8 from)
{
	op3(jit, wide, ORR_REG, to, ZR, from);
}

/* Moves between a register and the stack pointer, which ORR cannot name. */
static void mov_sp(struct jit *jit, u8 to, u8 from)
{
	put(jit, 0x91000000U | from << 5 | to);		/* add to, from, #0 */
}

static void movz(struct jit *jit, bool wide, u8 to, u16 imm, unsigned int shift)
{
	put(jit, 0x52800000U | sf(wide) | (shift / 16) << 21 | (u32)imm << 5 | to);
}

static void movk(struct jit *jit, bool wide, u8 to, u16 imm, unsigned int shift)
{
	put(jit, 0x72800000U | sf(wide) | (shift / 16) << 21 | (u32)imm << 5 | to);
}

/* A constant of 32 bits in two instructions, or of 64 in four, whatever its value. */
static void mov_imm64(struct jit *jit, u8 to, u64 imm)
{
	movz(jit, true, to, imm, 0);
	movk(jit, true, to, imm >> 16, 16);
	movk(jit, true, to, imm >> 32, 32);
	movk(jit, true, to, imm >> 48, 48);
}

static void mov_imm(struct jit *jit, bool wide, u8 to, s32 imm)
{
	if (wide) {
		mov_imm64(jit, to, (s64)imm);
		return;
	}
	movz(jit, false, to, (u32)imm, 0);
	movk(jit, false, to, (u32)imm >> 16, 16);
}

/* An offset of 16 bits with its sign, in one instruction. */
static void mov_off(struct jit *jit, u8 to, s16 off)
{
	if (off >= 0)
		movz(jit, true, to, off, 0);
	else
		put(jit, 0x92800000U | (u32)(u16)~off << 5 | to);	/* movn */
}

static void call(struct jit *jit, u64 function)
{
	mov_imm64(jit, SPARE, function);
	put(jit, 0xd63f0000U | SPARE << 5);		/* blr */
}

/* Two registers stored below the stack pointer, which moves down to them; and back. */
static void push(struct jit *jit, u8 first, u8 second)
{
	put(jit, 0xa9bf0000U | second << 10 | SP << 5 | first);	/* stp, [sp, #-16]! */
}

static void pop(struct jit *jit, u8 first, u8 second)
{
	put(jit, 0xa8c10000U | second << 10 | SP << 5 | first);	/* ldp, [sp], #16 */
}

/*
 * A branch, on a condition or always (`cc` below 0), to a place in the code. False when the
 * place is farther than the branch reaches, which is known when the code is written: while it
 * is measured, the places after this one are not known yet.
 */
static bool jump(struct jit *jit, int cc, u32 to)
{
	s32 distance = ((s32)to - (s32)jit->at) / INSN;
	bool reaches;

	if (cc < 0) {
		put(jit, 0x14000000U | ((u32)distance & GENMASK(25, 0)));
		reaches = distance >= -(1 << 25) && distance < (1 << 25);
	} else {
		put(jit, 0x54000000U | ((u32)distance & GENMASK(18, 0)) << 5 | cc);
		reaches = distance >= -(1 << 18) && distance < (1 << 18);
	}
	return reaches || !jit->out;
}

/* A branch on a condition to a place that comes later: `land` says that it is here. */
static u32 jump_ahead(struct jit *jit, u32 insn)
{
	put(jit, insn);
	return jit->at - INSN;
}

/* Puts the distance into the 19 bits from bit 5 of the branch at `from`. */
static void land(struct jit *jit, u32 from)
{
	u32 distance = (jit->at - from) / INSN;

	if (jit->out) {
		__le32 *insn = (__le32 *)(jit->out + from);

		*insn = cpu_to_le32(le32_to_cpu(*insn) | (distance & GENMASK(18, 0)) << 5);
	}
}

#define B_COND(cc)	(0x54000000U | (cc))
#define CBZ_X(reg)	(0xb4000000U | (reg))

/*
 * A program's stack, from its caller's on: the caller's frame record, the registers a function
 * keeps for its caller, and BPF's stack below them, which BPF's frame pointer is the top of. The
 * count of programs that jumped to one another is 0 from the kernel, and a program that jumps to
 * this one enters after that instruction, with the same registers kept.
 */
#define JUMPED_IN	(7 * INSN)

static u32 stack_of(const struct jit *jit)
{
	return round_up(jit->prog->aux->stack_depth, 16);
}

static void enter(struct jit *jit)
{
	push(jit, X29, X30);
	mov_sp(jit, X29, SP);
	push(jit, X19, X20);
	push(jit, X21, X22);
	push(jit, X25, X26);
	mov_sp(jit, X25, SP);
	movz(jit, true, TAIL_CALLS, 0, 0);
	/* JUMPED_IN */
	put(jit, 0xd1000000U | stack_of(jit) << 10 | SP << 5 | SP);	/* sub sp, sp, #stack */
}

static void put_back(struct jit *jit)
{
	put(jit, 0x91000000U | stack_of(jit) << 10 | SP << 5 | SP);	/* add sp, sp, #stack */
}

static void leave(struct jit *jit)
{
	put_back(jit);
	pop(jit, X25, X26);
	pop(jit, X21, X22);
	pop(jit, X19, X20);
	pop(jit, X29, X30);
	mov(jit, true, X0, native_of[BPF_REG_0]);
	put(jit, 0xd65f03c0U);					/* ret */
}

/* A load or a store with the address in two registers: `base` | Rm << 16 | Rn << 5 | Rt. */
#define STR_REG		0x38206800U
#define LDR_REG		0x38606800U
#define LDRS_REG	0x38a06800U
/* The size field of a load or a store: 1, 2, 4 or 8 bytes. */
static u32 size_bits(u8 size)
{
	switch (size) {
	case BPF_B:	return 0;
	case BPF_H:	return 1U << 30;
	case BPF_W:	return 2U << 30;
	}
	return 3U << 30;
}

/*
 * Goes on in the program that a map has at an index, in place of this one, with the same
 * context (the first argument). Without one there, or after too many, this one goes on.
 */
static void tail_call(struct jit *jit)
{
	u8 map = native_of[BPF_REG_2], index = native_of[BPF_REG_3];
	u32 outside, many, none;

	mov_imm64(jit, SPARE, offsetof(struct bpf_array, map.max_entries));
	op3(jit, false, LDR_REG | size_bits(BPF_W), SPARE, map, SPARE);
	mov(jit, false, index, index);
	op3(jit, false, SUBS_REG, ZR, index, SPARE);
	outside = jump_ahead(jit, B_COND(CC_HS));
	mov_imm64(jit, SPARE, MAX_TAIL_CALL_CNT);
	op3(jit, true, SUBS_REG, ZR, TAIL_CALLS, SPARE);
	many = jump_ahead(jit, B_COND(CC_HS));
	put(jit, 0x91000400U | TAIL_CALLS << 5 | TAIL_CALLS);		/* add x26, x26, #1 */
	mov_imm64(jit, SPARE, offsetof(struct bpf_array, ptrs));
	op3(jit, true, ADD_REG, SPARE, map, SPARE);
	put(jit, 0xf8607800U | index << 16 | SPARE << 5 | SPARE2);	/* ldr x11, [x10, x2, lsl #3] */
	none = jump_ahead(jit, CBZ_X(SPARE2));
	mov_imm64(jit, SPARE, offsetof(struct bpf_prog, bpf_func));
	op3(jit, false, LDR_REG | size_bits(BPF_DW), SPARE, SPARE2, SPARE);
	put(jit, 0x91000000U | JUMPED_IN << 10 | SPARE << 5 | SPARE);	/* add x10, x10, #in */
	put_back(jit);
	put(jit, 0xd61f0000U | SPARE << 5);				/* br x10 */
	land(jit, outside);
	land(jit, many);
	land(jit, none);
}

static bool arithmetic(struct jit *jit, const struct bpf_insn *insn)
{
	static const u32 ops[] = {
		[BPF_ADD >> 4] = ADD_REG, [BPF_SUB >> 4] = SUB_REG, [BPF_AND >> 4] = AND_REG,
		[BPF_OR >> 4] = ORR_REG, [BPF_XOR >> 4] = EOR_REG, [BPF_LSH >> 4] = LSLV,
		[BPF_RSH >> 4] = LSRV, [BPF_ARSH >> 4] = ASRV,
	};
	bool wide = BPF_CLASS(insn->code) == BPF_ALU64;
	bool from_reg = BPF_SRC(insn->code) == BPF_X;
	u8 op = BPF_OP(insn->code);
	u8 to = native_of[insn->dst_reg], from = native_of[insn->src_reg];
	u8 by = from_reg ? from : SPARE;

	switch (op) {
	case BPF_ADD:
	case BPF_SUB:
	case BPF_AND:
	case BPF_OR:
	case BPF_XOR:
	case BPF_LSH:
	case BPF_RSH:
	case BPF_ARSH:
		if (!from_reg)
			mov_imm(jit, wide, SPARE, insn->imm);
		op3(jit, wide, ops[op >> 4], to, to, by);
		return true;
	case BPF_MUL:
		if (!from_reg)
			mov_imm(jit, wide, SPARE, insn->imm);
		op3(jit, wide, 0x1b007c00U, to, to, by);		/* mul */
		return true;
	case BPF_DIV:
	case BPF_MOD:
		if (insn->off != 0 && insn->off != 1)
			return false;
		if (!from_reg)
			mov_imm(jit, wide, SPARE, insn->imm);
		if (op == BPF_DIV) {
			op3(jit, wide, insn->off ? SDIV : UDIV, to, to, by);
			return true;
		}
		op3(jit, wide, insn->off ? SDIV : UDIV, SPARE2, to, by);
		/* msub to, x11, by, to: what is left after the division. */
		put(jit, 0x1b008000U | sf(wide) | by << 16 | to << 10 | SPARE2 << 5 | to);
		return true;
	case BPF_NEG:
		op3(jit, wide, SUB_REG, to, ZR, to);
		return true;
	case BPF_END:
		/* In the narrow class the bit says to which order, and this one is little. */
		if (!wide && !from_reg) {
			switch (insn->imm) {
			case 16:
				put(jit, 0x53003c00U | to << 5 | to);	/* uxth */
				return true;
			case 32:
				mov(jit, false, to, to);
				return true;
			case 64:
				return true;
			}
			return false;
		}
		switch (insn->imm) {
		case 16:
			put(jit, 0x5ac00400U | to << 5 | to);		/* rev16 w */
			put(jit, 0x53003c00U | to << 5 | to);		/* uxth */
			return true;
		case 32:
			put(jit, 0x5ac00800U | to << 5 | to);		/* rev w */
			return true;
		case 64:
			put(jit, 0xdac00c00U | to << 5 | to);		/* rev x */
			return true;
		}
		return false;
	case BPF_MOV:
		if (!from_reg) {
			mov_imm(jit, wide, to, insn->imm);
			return true;
		}
		switch (insn->off) {
		case 0:
			mov(jit, wide, to, from);
			return true;
		case 8:
			put(jit, (wide ? 0x93401c00U : 0x13001c00U) | from << 5 | to);
			return true;
		case 16:
			put(jit, (wide ? 0x93403c00U : 0x13003c00U) | from << 5 | to);
			return true;
		case 32:
			put(jit, 0x93407c00U | from << 5 | to);	/* sxtw */
			return wide;
		}
		return false;
	}
	return false;
}

static int condition(u8 op)
{
	switch (op) {
	case BPF_JEQ:	return CC_EQ;
	case BPF_JNE:
	case BPF_JSET:	return CC_NE;
	case BPF_JGT:	return CC_HI;
	case BPF_JGE:	return CC_HS;
	case BPF_JLT:	return CC_LO;
	case BPF_JLE:	return CC_LS;
	case BPF_JSGT:	return CC_GT;
	case BPF_JSGE:	return CC_GE;
	case BPF_JSLT:	return CC_LT;
	case BPF_JSLE:	return CC_LE;
	}
	return -1;
}

static bool go(struct jit *jit, const struct bpf_insn *insn, u32 index)
{
	bool wide = BPF_CLASS(insn->code) == BPF_JMP;
	bool from_reg = BPF_SRC(insn->code) == BPF_X;
	u8 to = native_of[insn->dst_reg], from = native_of[insn->src_reg];
	u8 op = BPF_OP(insn->code);
	u64 function;
	bool fixed;
	int cc;

	switch (op) {
	case BPF_JA:
		return jump(jit, -1, jit->start[index + 1 + (wide ? insn->off : insn->imm)]);
	case BPF_CALL:
		if (!wide || insn->src_reg == BPF_PSEUDO_KFUNC_CALL ||
		    bpf_jit_get_func_addr(jit->prog, insn, jit->placed, &function, &fixed))
			return false;
		call(jit, function);
		mov(jit, true, native_of[BPF_REG_0], X0);
		return true;
	case BPF_TAIL_CALL:
		tail_call(jit);
		return true;
	case BPF_EXIT:
		if (index + 1 != jit->prog->len)
			return jump(jit, -1, jit->start[jit->prog->len]);
		return true;
	}
	cc = condition(op);
	if (cc < 0)
		return false;
	if (!from_reg)
		mov_imm(jit, wide, SPARE, insn->imm);
	op3(jit, wide, op == BPF_JSET ? ANDS_REG : SUBS_REG, ZR, to, from_reg ? from : SPARE);
	return jump(jit, cc, jit->start[index + 1 + insn->off]);
}

/* The address `base` + `off`, in `to`. */
static void address(struct jit *jit, u8 to, u8 base, s16 off)
{
	mov_off(jit, to, off);
	op3(jit, true, ADD_REG, to, base, to);
}

static bool load(struct jit *jit, u8 size, bool is_signed, u8 to, u8 base, s16 off)
{
	if (is_signed && size == BPF_DW)
		return false;
	mov_off(jit, SPARE, off);
	put(jit, (is_signed ? LDRS_REG : LDR_REG) | size_bits(size) | SPARE << 16 | base << 5 | to);
	return true;
}

static void store(struct jit *jit, u8 size, u8 from, u8 base, s16 off)
{
	mov_off(jit, SPARE, off);
	put(jit, STR_REG | size_bits(size) | SPARE << 16 | base << 5 | from);
}

/*
 * What a program may read where there may be no memory. `how` is the instruction's size and
 * whether the value has a sign. Where there is none, the value is 0.
 */
static u64 read_maybe(const void *from, u32 how)
{
	union {
		u8 b;
		u16 h;
		u32 w;
		u64 dw;
	} value = { .dw = 0 };
	bool is_signed = BPF_MODE(how) == BPF_PROBE_MEMSX;

	if (copy_from_kernel_nofault(&value, from, bpf_size_to_bytes(BPF_SIZE(how))))
		return 0;
	switch (BPF_SIZE(how)) {
	case BPF_B:
		return is_signed ? (u64)(s8)value.b : value.b;
	case BPF_H:
		return is_signed ? (u64)(s16)value.h : value.h;
	case BPF_W:
		return is_signed ? (u64)(s32)value.w : value.w;
	}
	return value.dw;
}

static void load_maybe(struct jit *jit, const struct bpf_insn *insn)
{
	address(jit, SPARE2, native_of[insn->src_reg], insn->off);
	/* What a call may change and BPF still wants. */
	push(jit, X0, X1);
	push(jit, X2, X3);
	push(jit, X4, X7);
	push(jit, X9, SPARE3);
	mov(jit, true, X0, SPARE2);
	movz(jit, false, X1, insn->code, 0);
	call(jit, (unsigned long)read_maybe);
	mov(jit, true, SPARE2, X0);
	pop(jit, X9, SPARE3);
	pop(jit, X4, X7);
	pop(jit, X2, X3);
	pop(jit, X0, X1);
	mov(jit, true, native_of[insn->dst_reg], SPARE2);
}

/* The exclusive loads and stores, of 32 bits or 64. */
static void load_exclusive(struct jit *jit, bool wide, u8 to, u8 at)
{
	put(jit, (wide ? 0xc85f7c00U : 0x885f7c00U) | at << 5 | to);
}

static void store_exclusive(struct jit *jit, bool wide, bool release, u8 status, u8 from, u8 at)
{
	put(jit, (wide ? 0xc8007c00U : 0x88007c00U) | (release ? BIT(15) : 0) | status << 16 |
		 at << 5 | from);
}

#define DMB_ISH		0xd5033bbfU
#define CBNZ_W(reg)	(0x35000000U | (reg))

/* Branches back to `again` while the store did not take. */
static void again_while(struct jit *jit, u8 status, u32 again)
{
	s32 distance = ((s32)again - (s32)jit->at) / INSN;

	put(jit, CBNZ_W(status) | ((u32)distance & GENMASK(18, 0)) << 5);
}

/*
 * Changes memory in one step, and with BPF_FETCH gives what was there, by an exclusive load and
 * store, which every ARM64 processor has. A change that gives what was there orders all memory
 * around it, as the kernel's own atomic operations that return a value do.
 */
static bool atomic(struct jit *jit, const struct bpf_insn *insn)
{
	static const u32 ops[] = {
		[BPF_ADD >> 4] = ADD_REG, [BPF_AND >> 4] = AND_REG,
		[BPF_OR >> 4] = ORR_REG, [BPF_XOR >> 4] = EOR_REG,
	};
	u8 size = BPF_SIZE(insn->code);
	bool wide = size == BPF_DW;
	u8 to = native_of[insn->dst_reg], from = native_of[insn->src_reg];
	u8 r0 = native_of[BPF_REG_0];
	u32 again, differs;
	s32 op = insn->imm;

	if (op == BPF_LOAD_ACQ) {
		static const u32 ldar[] = {
			[BPF_B >> 3] = 0x08dffc00U, [BPF_H >> 3] = 0x48dffc00U,
			[BPF_W >> 3] = 0x88dffc00U, [BPF_DW >> 3] = 0xc8dffc00U,
		};

		address(jit, SPARE2, from, insn->off);
		put(jit, ldar[size >> 3] | SPARE2 << 5 | to);
		return true;
	}
	if (op == BPF_STORE_REL) {
		static const u32 stlr[] = {
			[BPF_B >> 3] = 0x089ffc00U, [BPF_H >> 3] = 0x489ffc00U,
			[BPF_W >> 3] = 0x889ffc00U, [BPF_DW >> 3] = 0xc89ffc00U,
		};

		address(jit, SPARE2, to, insn->off);
		put(jit, stlr[size >> 3] | SPARE2 << 5 | from);
		return true;
	}
	if (size != BPF_W && size != BPF_DW)
		return false;
	address(jit, SPARE2, to, insn->off);
	switch (op) {
	case BPF_ADD:
	case BPF_AND:
	case BPF_OR:
	case BPF_XOR:
		again = jit->at;
		load_exclusive(jit, wide, SPARE, SPARE2);
		op3(jit, wide, ops[op >> 4], SPARE, SPARE, from);
		store_exclusive(jit, wide, false, SPARE3, SPARE, SPARE2);
		again_while(jit, SPARE3, again);
		return true;
	case BPF_ADD | BPF_FETCH:
	case BPF_AND | BPF_FETCH:
	case BPF_OR | BPF_FETCH:
	case BPF_XOR | BPF_FETCH:
		again = jit->at;
		load_exclusive(jit, wide, SPARE, SPARE2);
		op3(jit, wide, ops[(op & ~BPF_FETCH) >> 4], SPARE3, SPARE, from);
		store_exclusive(jit, wide, true, SPARE4, SPARE3, SPARE2);
		again_while(jit, SPARE4, again);
		put(jit, DMB_ISH);
		mov(jit, wide, from, SPARE);
		return true;
	case BPF_XCHG:
		again = jit->at;
		load_exclusive(jit, wide, SPARE, SPARE2);
		store_exclusive(jit, wide, true, SPARE4, from, SPARE2);
		again_while(jit, SPARE4, again);
		put(jit, DMB_ISH);
		mov(jit, wide, from, SPARE);
		return true;
	case BPF_CMPXCHG:
		/* What is compared is in BPF's register 0, and what was there goes there. */
		again = jit->at;
		load_exclusive(jit, wide, SPARE, SPARE2);
		op3(jit, wide, EOR_REG, SPARE3, SPARE, r0);
		differs = jump_ahead(jit, (wide ? BIT(31) : 0) | CBNZ_W(SPARE3));
		store_exclusive(jit, wide, true, SPARE4, from, SPARE2);
		again_while(jit, SPARE4, again);
		put(jit, DMB_ISH);
		land(jit, differs);
		mov(jit, wide, r0, SPARE);
		return true;
	}
	return false;
}

static bool one(struct jit *jit, const struct bpf_insn *insn, u32 index)
{
	u8 to = native_of[insn->dst_reg], from = native_of[insn->src_reg];
	u8 size = BPF_SIZE(insn->code);

	switch (BPF_CLASS(insn->code)) {
	case BPF_ALU:
	case BPF_ALU64:
		return arithmetic(jit, insn);
	case BPF_JMP:
	case BPF_JMP32:
		return go(jit, insn, index);
	case BPF_LD:
		if (insn->code != (BPF_LD | BPF_IMM | BPF_DW))
			return false;
		/* A function's address may change between the two times: the same length always. */
		mov_imm64(jit, to, (u64)(u32)insn[1].imm << 32 | (u32)insn[0].imm);
		return true;
	case BPF_LDX:
		switch (BPF_MODE(insn->code)) {
		case BPF_MEM:
			return load(jit, size, false, to, from, insn->off);
		case BPF_MEMSX:
			return load(jit, size, true, to, from, insn->off);
		case BPF_PROBE_MEM:
		case BPF_PROBE_MEMSX:
			load_maybe(jit, insn);
			return true;
		}
		return false;
	case BPF_ST:
		if (BPF_MODE(insn->code) == BPF_NOSPEC) {
			/* Nothing after this runs ahead of what came before it. */
			put(jit, 0xd503379fU);			/* dsb nsh */
			put(jit, 0xd5033fdfU);			/* isb */
			return true;
		}
		if (BPF_MODE(insn->code) != BPF_MEM)
			return false;
		mov_imm(jit, size == BPF_DW, SPARE2, insn->imm);
		store(jit, size, SPARE2, to, insn->off);
		return true;
	case BPF_STX:
		if (BPF_MODE(insn->code) == BPF_ATOMIC)
			return atomic(jit, insn);
		if (BPF_MODE(insn->code) != BPF_MEM)
			return false;
		store(jit, size, from, to, insn->off);
		return true;
	}
	return false;
}

bool hosted_jit_program(struct jit *jit)
{
	const struct bpf_prog *prog = jit->prog;
	u32 index;

	/* BPF's stack is at most 512 bytes, which one instruction moves the stack pointer by. */
	if (stack_of(jit) > 0xfff)
		return false;
	jit->at = 0;
	enter(jit);
	for (index = 0; index < prog->len; index++) {
		const struct bpf_insn *insn = &prog->insnsi[index];

		jit->start[index] = jit->at;
		if (!one(jit, insn, index)) {
			pr_info_once("bpf_jit: instruction %02x is left to the interpreter\n",
				     insn->code);
			return false;
		}
		/* The second half of a constant is no instruction. */
		if (insn->code == (BPF_LD | BPF_IMM | BPF_DW))
			jit->start[++index] = jit->at;
	}
	jit->start[prog->len] = jit->at;
	leave(jit);
	return true;
}
