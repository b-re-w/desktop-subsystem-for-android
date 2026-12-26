/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Where the host enters the kernel, in place of x86_64/start.s, which brings a processor from
 * its 32 bit mode to the kernel. The host's processor is in 64 bit mode already, with the
 * image loaded and its addresses filled in.
 */
#include <i386/asm.h>
#include <i386/proc_reg.h>
#include <hosted/hosted_asm.h>
#include <assym.s>
#include <config_dtrace.h>

/*
 * The stack the kernel starts on, which is processor 0's interrupt stack until
 * cpu_data_realloc() makes another. It is laid out as every kernel stack (CPU_DATA() in
 * cpu_data.h): one page after a multiple of its size, with the processor's pointer in the
 * frame at its top. It is in the image, where the host does not look for stacks, so no interrupt
 * comes by itself while it runs.
 */
	.section __DATA, __data
	.align	14
	.space	4096
	.globl	EXT(low_intstack)
	.globl	EXT(gIOHibernateRestoreStack)
EXT(low_intstack):
EXT(gIOHibernateRestoreStack):
	.space	INTSTACK_SIZE - IKS_SIZE
	.globl	EXT(low_eintstack)
	.globl	EXT(gIOHibernateRestoreStackEnd)
EXT(low_eintstack):
EXT(gIOHibernateRestoreStackEnd):
	.space	IKS_SIZE

/* No machine check comes to a host program, so nothing runs on this one. */
	.globl	EXT(mc_task_stack)
	.globl	EXT(mc_task_stack_end)
EXT(mc_task_stack):
	.space	16
EXT(mc_task_stack_end):

/* Descriptor tables and real mode code are the host's: these are names that are asked for. */
	.globl	EXT(protected_mode_gdtr)
	.globl	EXT(master_gdtr)
EXT(protected_mode_gdtr):
EXT(master_gdtr):
	.space	16
	.globl	EXT(real_mode_bootstrap_base)
	.globl	EXT(real_mode_bootstrap_end)
EXT(real_mode_bootstrap_base):
EXT(real_mode_bootstrap_end):
	.space	16

	.section __TEXT, __text
	.code64

/*
 * hosted_start(const struct hosted_host *table), with the System V calling convention, on a
 * stack of the host's that the kernel leaves at once.
 */
	.globl	EXT(hosted_start)
	.align	4, 0x90
EXT(hosted_start):
	cld
	movq	EXT(cpu_data_ptr)(%rip), %rax
	leaq	EXT(low_eintstack)(%rip), %rsp
	movq	%rax, KSS_CPU_DATA(%rsp)
	xorl	%ebp, %ebp
	call	EXT(hosted_main)
	ud2

/*
 * The same for each processor after the first. The host starts a thread at the address it is given
 * and hands it the table, so the address says which processor it is: 16 bytes for each.
 */
	.globl	EXT(hosted_processor_entries)
	.align	4, 0x90
EXT(hosted_processor_entries):
	.rept	MAX_CPUS
	.align	4, 0x90
	leaq	0(%rip), %rax
	jmp	processor_entry
	.endr
	.align	4, 0x90
processor_entry:
	cld
	leaq	EXT(hosted_processor_entries)(%rip), %rcx
	subq	%rcx, %rax
	shrq	$4, %rax
	leaq	EXT(cpu_data_ptr)(%rip), %rcx
	movq	(%rcx,%rax,8), %rax
	movq	CPU_INT_STACK_TOP(%rax), %rsp	/* it has the processor's pointer already */
	movq	CPU_ACTIVE_THREAD(%rax), %rcx
	movq	%rcx, KSS_THREAD(%rsp)
	xorl	%ebp, %ebp
	call	EXT(hosted_processor_main)
	ud2

/*
 * hosted_on_interrupt_stack(function, argument, top): calls function(argument) on the stack that
 * ends at `top`, and returns on this one.
 */
	.globl	EXT(hosted_on_interrupt_stack)
	.align	4, 0x90
EXT(hosted_on_interrupt_stack):
	pushq	%rbp
	movq	%rsp, %rbp
	movq	%rdx, %rsp
	andq	$-16, %rsp
	movq	%rdi, %rax
	movq	%rsi, %rdi
	call	*%rax
	movq	%rbp, %rsp
	popq	%rbp
	ret

/*
 * Where a processor that runs the kernel's own code takes an interrupt. The host has stopped its
 * thread there, turned its interrupts off, and written what it was doing on its stack: the flags and
 * the address it was at right below where its stack pointer was, as a call would have left them, and
 * below those, at a multiple of 16, a struct hosted_registers (hosted_door.h). The thread
 * goes on here with its stack pointer at that. A register that is not given back here is one that a
 * C function keeps.
 *
 * The host knows the labels. From hosted_interrupt_on, where the processor takes interrupts again,
 * the stack pointer is at the record, and another interrupt starts this again with that record.
 * From hosted_interrupt_out the record is given back, and another makes a new one.
 *
 * hosted_fault_entry is where it goes on when the kernel's own code touched an address of the
 * kernel's that has no memory yet. The host has done the same, and hosted_fault() gets the record,
 * the address and whether it was a write. The way back is an interrupt's.
 */
	.globl	EXT(hosted_fault_entry)
	.globl	EXT(hosted_interrupt_entry)
	.globl	EXT(hosted_interrupt_on)
	.globl	EXT(hosted_interrupt_out)
	.globl	EXT(hosted_interrupt_flags)
	.globl	EXT(hosted_interrupt_return)
	.align	4, 0x90
EXT(hosted_fault_entry):
	cld
	subq	$512, %rsp
	fxsave64	(%rsp)
	call	EXT(hosted_fault)
	jmp	interrupt_done
	.align	4, 0x90
EXT(hosted_interrupt_entry):
	cld
	movq	%rsp, %rdi
	/* A few of the kernel's functions use these registers, and so do the host's. */
	subq	$512, %rsp
	fxsave64	(%rsp)
	call	EXT(hosted_interrupt)
interrupt_done:
	fxrstor64	(%rsp)
	addq	$512, %rsp
	LOAD_STACK(%rax)
	movq	$1, STACK_FIELD(KSS_INTERRUPTS_ON, %rax)
EXT(hosted_interrupt_on):
	/* One that came since hosted_interrupt() looked found interrupts off, and waits. */
	movq	STACK_FIELD(KSS_CPU_DATA, %rax), %rcx
	movq	CPU_HOSTED_PENDING(%rcx), %rcx
	cmpq	$0, (%rcx)
	je	1f
	movq	$0, STACK_FIELD(KSS_INTERRUPTS_ON, %rax)
	jmp	EXT(hosted_interrupt_entry)
1:
	movq	48(%rsp), %r11
	movq	56(%rsp), %r10
	movq	64(%rsp), %r9
	movq	72(%rsp), %r8
	movq	80(%rsp), %rax
	movq	88(%rsp), %rcx
	movq	96(%rsp), %rdx
	movq	104(%rsp), %rsi
	movq	112(%rsp), %rdi
	movq	152(%rsp), %rsp
EXT(hosted_interrupt_out):
	leaq	-16(%rsp), %rsp
EXT(hosted_interrupt_flags):
	popfq
EXT(hosted_interrupt_return):
	ret

/*
 * hosted_try_copy(to, from, length): copies, and returns how many bytes are left. That is 0 unless
 * it came to memory that is not there: the host then has the processor go on at the end of the
 * instruction, with what it had left to do in %rcx (host_table.h, fault_continue).
 */
	.globl	EXT(hosted_try_copy)
	.globl	EXT(hosted_try_copy_from)
	.globl	EXT(hosted_try_copy_to)
	.align	4, 0x90
EXT(hosted_try_copy):
	movq	%rdx, %rcx
	cld
EXT(hosted_try_copy_from):
	rep
	movsb
EXT(hosted_try_copy_to):
	movq	%rcx, %rax
	ret

/*
 * A thread goes to its program, for the first time and after a call or a fault. What the kernel did
 * for it is over, so its stack begins again. In the program's compartment it begins further down: the
 * end of the stack is hosted_to_program()'s there, which waits in the host's process for this thread.
 */
	.globl	EXT(thread_bootstrap_return)
	.globl	EXT(thread_exception_return)
	.align	4, 0x90
EXT(thread_bootstrap_return):
#if CONFIG_DTRACE
	andq	$-16, %rsp
	call	EXT(dtrace_thread_bootstrap)
#endif
EXT(thread_exception_return):
	LOAD_STACK(%rax)
	movq	$0, STACK_FIELD(KSS_INTERRUPTS_ON, %rax)
	xorl	%ebp, %ebp
	movl	%cs, %ecx
	testb	$3, %cl
	jnz	1f
	leaq	STACK_FIELD(-HOSTED_LOOP_ROOM, %rax), %rsp
	call	EXT(hosted_door_ends)
	/* It is in the host's process now, and something is to be done before the program goes on. */
	LOAD_STACK(%rax)
1:
	leaq	STACK_FIELD(0, %rax), %rsp
	call	EXT(hosted_to_program)
	ud2

/*
 * Entries from a mode of the processor, or from a sleep of the machine, that a host program
 * never comes from.
 */
	.globl	EXT(_start)
	.globl	EXT(pstart)
	.globl	EXT(slave_pstart)
	.globl	EXT(hibernate_machine_entrypoint)
	.globl	EXT(acpi_sleep_cpu)
	.globl	EXT(acpi_wake_prot)
	.globl	EXT(acpi_wake_prot_entry)
	.align	4, 0x90
EXT(_start):
EXT(pstart):
EXT(slave_pstart):
EXT(hibernate_machine_entrypoint):
EXT(acpi_sleep_cpu):
EXT(acpi_wake_prot):
EXT(acpi_wake_prot_entry):
	leaq	never_entered(%rip), %rdi
	andq	$-16, %rsp
	call	EXT(hosted_not_yet)
	ud2

	.section __TEXT, __const
never_entered:
	.asciz	"an entry that only a real machine has"
