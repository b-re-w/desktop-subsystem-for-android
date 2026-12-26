/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The memory of a program, used by the kernel's code in the program's compartment (asm/direct.h).
 *
 * hosted_ring(), which uses none of it, is here for the same reason: it has an instruction that only
 * ring 0 may use.
 *
 * The code may leave the compartment at any instruction and go on in the kernel's process, where the
 * program's memory is not, and where stac and clac are no instructions a program may use. So each
 * function asks the processor itself, in the same stretch, whether it is in ring 0, and every
 * instruction from that question up to and with clac is in hosted_direct_ways, with the place to go on
 * at from there. The registers say at each of them what is done, nothing is on the stack, and no memory
 * of the kernel but the copy's own is touched while the program's is open.
 *
 * A fixup closes the program's memory by the flag itself (AC), which every ring may change, so it does
 * so wherever it runs.
 */

#include <linux/linkage.h>

#define AC	0x40000

.macro WAY begin:req, end:req, fixup:req
	.pushsection .rodata.hosted_direct, "a", @progbits
	.long	\begin - ., \end - ., \fixup - .
	.popsection
.endm

.macro CLOSE
	pushfq
	andq	$~AC, (%rsp)
	popfq
.endm

	.pushsection .rodata.hosted_direct, "a", @progbits
	.balign	4
	.globl	hosted_direct_ways
hosted_direct_ways:
	.popsection

	.text

/*
 * unsigned long hosted_direct_copy(void *to, const void *from, unsigned long count, bool guarded)
 *
 * Returns how many of the bytes are left, all of them outside of a compartment.
 */
SYM_FUNC_START(hosted_direct_copy)
	movzbl	%cl, %r8d
	movq	%rdx, %rcx
.Lcopy_begin:
	movl	%cs, %eax
	testb	$3, %al
	jnz	.Lcopied
	testl	%r8d, %r8d
	jz	1f
	stac
1:	rep movsb
	testl	%r8d, %r8d
	jz	.Lcopied
	clac
.Lcopied:
	movq	%rcx, %rax
	ret
SYM_FUNC_END(hosted_direct_copy)
	WAY	.Lcopy_begin, .Lcopied, hosted_direct_left

/* unsigned long hosted_direct_clear(void *to, unsigned long count, bool guarded) */
SYM_FUNC_START(hosted_direct_clear)
	movzbl	%dl, %r8d
	movq	%rsi, %rcx
	xorl	%eax, %eax
.Lclear_begin:
	movl	%cs, %edx
	testb	$3, %dl
	jnz	.Lcleared
	testl	%r8d, %r8d
	jz	1f
	stac
1:	rep stosb
	testl	%r8d, %r8d
	jz	.Lcleared
	clac
.Lcleared:
	movq	%rcx, %rax
	ret
SYM_FUNC_END(hosted_direct_clear)
	WAY	.Lclear_begin, .Lcleared, hosted_direct_left

SYM_CODE_START(hosted_direct_left)
	CLOSE
	movq	%rcx, %rax
	ret
SYM_CODE_END(hosted_direct_left)

/*
 * bool hosted_direct_word(u32 *word, u32 *old, u32 new, bool guarded)
 *
 * What was done to the word must not be done again, so the instructions behind the locked one have a
 * place of their own to go on at.
 */
SYM_FUNC_START(hosted_direct_word)
	movzbl	%cl, %r8d
	movl	(%rsi), %eax
.Lword_begin:
	movl	%cs, %ecx
	testb	$3, %cl
	jnz	.Lword_not
	testl	%r8d, %r8d
	jz	1f
	stac
1:	lock cmpxchgl %edx, (%rdi)
.Lword_done:
	testl	%r8d, %r8d
	jz	.Lword_closed
	clac
.Lword_closed:
	movl	%eax, (%rsi)
	movl	$1, %eax
	ret
.Lword_not:
	xorl	%eax, %eax
	ret
SYM_FUNC_END(hosted_direct_word)
	WAY	.Lword_begin, .Lword_done, hosted_direct_not
	WAY	.Lword_done, .Lword_closed, hosted_direct_done

SYM_CODE_START(hosted_direct_not)
	CLOSE
	xorl	%eax, %eax
	ret
SYM_CODE_END(hosted_direct_not)

SYM_CODE_START(hosted_direct_done)
	CLOSE
	movl	%eax, (%rsi)
	movl	$1, %eax
	ret
SYM_CODE_END(hosted_direct_done)

/*
 * bool hosted_ring(unsigned long cpu)
 *
 * The host does what the halt asks for and goes on behind it. Code that left the compartment before the
 * halt has the kernel's process ask the host instead: there it is no instruction a program may use.
 */
SYM_FUNC_START(hosted_ring)
.Lring_begin:
	movl	%cs, %eax
	testb	$3, %al
	jnz	.Lring_not
	hlt
.Lring_done:
	movl	$1, %eax
	ret
.Lring_not:
	xorl	%eax, %eax
	ret
SYM_FUNC_END(hosted_ring)
	WAY	.Lring_begin, .Lring_done, hosted_ring_not

SYM_CODE_START(hosted_ring_not)
	xorl	%eax, %eax
	ret
SYM_CODE_END(hosted_ring_not)

	.pushsection .rodata.hosted_direct, "a", @progbits
	.globl	hosted_direct_ways_end
hosted_direct_ways_end:
	.popsection
