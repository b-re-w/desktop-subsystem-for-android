/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Interrupts of a kernel that is a host program. The host sets a bit in the processor's word of the
 * host table. A processor that runs the kernel's own code with interrupts on is stopped by the host
 * where it is and goes on at hosted_interrupt_entry (hosted_entry.s). One that has them off looks at
 * its word when it turns them on. The interrupt flag is a word of the stack that runs (cpu_data.h),
 * where the host reads it.
 *
 * With interrupts on, a thread may be at another processor after any instruction. So what follows
 * looks at a processor's data with interrupts off, or looks again.
 *
 * What the kernel then does is what it does on a real machine: interrupt() in i386/trap.c runs on
 * the interrupt stack with the vector that a machine would give.
 */
#include <mach/mach_types.h>
#include <kern/ast.h>
#include <kern/assert.h>
#include <kern/cpu_number.h>
#include <kern/misc_protos.h>
#include <kern/recount.h>
#include <kern/task.h>
#include <kern/thread.h>
#include <i386/cpu_data.h>
#include <i386/eflags.h>
#include <i386/lapic.h>
#include <i386/machine_routines.h>
#include <i386/seg.h>
#include <i386/trap.h>
#include <i386/trap_internal.h>
#include <stddef.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_door.h>
#include <hosted/hosted_space.h>
#include <hosted/hosted_pages.h>

extern void kernel_preempt_check(void);
extern void interrupt(x86_saved_state_t *state);

/* What hosted_on_interrupt_stack() (hosted_entry.s) hands on. */
struct taking {
	x86_saved_state_t state;        /* where the kernel was */
	unsigned long bits;             /* what to take beside the processor's word */
};
extern void hosted_on_interrupt_stack(void (*function)(struct taking *), struct taking *taking,
    vm_offset_t top);

_Static_assert(offsetof(struct hosted_registers, r11) == 48 &&
    offsetof(struct hosted_registers, rdi) == 112 &&
    offsetof(struct hosted_registers, rsp) == 152, "hosted_entry.s and hosted_way_in.s read these");

extern void hosted_interrupt_entry(void);
extern void hosted_interrupt_on(void);
extern void hosted_interrupt_out(void);
extern void hosted_interrupt_flags(void);
extern void hosted_interrupt_return(void);
extern void hosted_interrupt(const struct hosted_registers *was);
extern void hosted_fault_entry(void);
extern void hosted_fault(const struct hosted_registers *was, uint64_t address, uint64_t written);

static inline bool
waits(void)
{
	return __atomic_load_n(current_cpu_datap()->cpu_hosted_pending, __ATOMIC_ACQUIRE) != 0;
}

/* Whether the thread is to give way to another one now. */
static inline bool
preemption_is_due(void)
{
	return get_preemption_level() == 0 && (current_cpu_datap()->cpu_pending_ast & AST_URGENT);
}

static inline void
set_interrupts_on(bool on)
{
	os_compiler_barrier();
	hosted_stack_end()->interrupts_on = on;
	os_compiler_barrier();
}

static void
vector(struct taking *taking, uint16_t number)
{
	taking->state.ss_64.isf.trapno = number;
	interrupt(&taking->state);
}

/* On the interrupt stack, as the entry of an interrupt in x86_64/idt64.s. */
static void
take_on_interrupt_stack(struct taking *taking)
{
	cpu_data_t *cdp = current_cpu_datap();
	x86_saved_state_t *before = cdp->cpu_int_state;
	thread_t thread = current_thread();
	unsigned long bits = taking->bits;

	cdp->cpu_int_state = &taking->state;
	recount_enter_intel_interrupt(&taking->state);
	if (get_threadtask_early(thread) != TASK_NULL && get_threadtask_early(thread)->vtimers != 0) {
		cdp->cpu_pending_ast |= AST_BSD;
		thread_ast_set(thread, AST_BSD);
	}
	cdp->cpu_interrupt_level++;

	for (;;) {
		bits |= __atomic_exchange_n(cdp->cpu_hosted_pending, 0, __ATOMIC_ACQ_REL);
		if (bits == 0) {
			break;
		}
		if (bits & HOSTED_IRQ_STOP) {
			hosted_stop();
		}
		/* The time first: what follows asks for it. */
		if (bits & HOSTED_IRQ_CLOCK) {
			hosted_time_changed();
		}
		if (bits & HOSTED_IRQ_CALL) {
			vector(taking, LAPIC_VECTOR(INTERPROCESSOR));
		}
		if (bits & HOSTED_IRQ_RESCHEDULE) {
			vector(taking, LAPIC_VECTOR(KICK));
		}
		if (bits & HOSTED_IRQ_TIMER) {
			vector(taking, LAPIC_VECTOR(TIMER));
		}
		if (bits & HOSTED_IRQ_ROOM) {
			hosted_room_came();
		}
		if (bits & HOSTED_IRQ_QUEUE) {
			hosted_queues_came();
		}
		if (bits & HOSTED_IRQ_GUEST) {
			hosted_programs_came();
		}
		if (bits & HOSTED_IRQ_GONE) {
			hosted_programs_gone();
		}
		/* The others tell of what this kernel does not ask the host for. */
		bits = 0;
	}

	cdp->cpu_interrupt_level--;
	recount_leave_intel_interrupt();
	cdp->cpu_int_state = before;
}

/*
 * Takes what waits, and `bits`, as an interrupt of the kernel's code or of a program's. Interrupts are
 * off, and stay off. The processor stays the same.
 */
static void
take(unsigned long bits, uint64_t rip, uint64_t rsp, uint64_t rbp, bool program)
{
	cpu_data_t *cdp = current_cpu_datap();
	struct hosted_stack_end *end = HOSTED_STACK_END(cdp->cpu_int_stack_top);
	struct taking taking = {
		.state.flavor = x86_SAVED_STATE64,
		.state.ss_64.rbp = rbp,
		.state.ss_64.isf.rip = rip,
		.state.ss_64.isf.cs = program ? USER64_CS : KERNEL64_CS,
		.state.ss_64.isf.rsp = rsp,
		.state.ss_64.isf.ss = program ? USER_DS : KERNEL64_SS,
		.bits = bits,
	};

	assert(!ml_get_interrupts_enabled() && cdp->cpu_interrupt_level == 0);
	/* What a processor's data says of the thread is the stack's here. */
	end->active_thread = current_thread_volatile();
	end->preemption_level = get_preemption_level() + 1;
	end->interrupt_level = 1;
	hosted_on_interrupt_stack(take_on_interrupt_stack, &taking, cdp->cpu_int_stack_top);
	end->interrupt_level = 0;
}

void
hosted_take_from_program(const x86_saved_state64_t *registers)
{
	if (waits()) {
		take(0, registers->isf.rip, registers->isf.rsp, registers->rbp, true);
	} else {
		/* It was taken already. The time until now was the program's all the same. */
		recount_leave_user();
	}
}

/*
 * Interrupts are on. Takes what waits, `bits`, and the preemption that is due, and they are on again.
 * What comes while they are off is not brought by the host, so this looks again when they are on.
 */
__attribute__((noinline))
static void
take_and_preempt(unsigned long bits)
{
	do {
		set_interrupts_on(false);
		if (bits != 0 || waits()) {
			take(bits, (uint64_t)__builtin_return_address(0), (uint64_t)__builtin_frame_address(0),
			    (uint64_t)__builtin_frame_address(0), false);
			bits = 0;
		}
		if (preemption_is_due()) {
			/* The thread may be on another processor when this returns. */
			ast_taken_kernel();
		}
		set_interrupts_on(true);
	} while (waits() || preemption_is_due());
}

/* From hosted_interrupt_entry. Interrupts are off, and are turned on there. */
void
hosted_interrupt(const struct hosted_registers *was)
{
	do {
		if (waits()) {
			take(0, was->rip, was->rsp, was->rbp, false);
		}
		if (preemption_is_due()) {
			ast_taken_kernel();
		}
	} while (waits() || preemption_is_due());
}

/*
 * From hosted_fault_entry. The kernel's own code, which had interrupts on, touched `address`, where
 * the host shows nothing. Interrupts are off, and are turned on there. What a real machine's page
 * fault does is done: the kernel brings the page, goes on where the code says that it can do without
 * it, or panics.
 */
void
hosted_fault(const struct hosted_registers *was, uint64_t address, uint64_t written)
{
	x86_saved_state_t state = {
		.flavor = x86_SAVED_STATE64,
		.ss_64 = {
			.rdi = was->rdi, .rsi = was->rsi, .rdx = was->rdx, .r10 = was->r10,
			.r8 = was->r8, .r9 = was->r9, .cr2 = address, .r15 = was->r15,
			.r14 = was->r14, .r13 = was->r13, .r12 = was->r12, .r11 = was->r11,
			.rbp = was->rbp, .rbx = was->rbx, .rcx = was->rcx, .rax = was->rax,
			.isf = {
				.trapno = T_PAGE_FAULT, .err = written ? T_PF_WRITE : 0,
				.rip = was->rip, .cs = KERNEL64_CS, .rflags = was->rflags | EFL_IF,
				.rsp = was->rsp, .ss = KERNEL64_SS,
			},
		},
	};

	/* It turns interrupts on for what may wait. */
	kernel_trap(&state, NULL);
	if (state.ss_64.isf.rip != was->rip) {
		/* The way back takes the address from where a call would have left it. */
		((uint64_t *)was->rsp)[-1] = state.ss_64.isf.rip;
	}
	if (ml_get_interrupts_enabled()) {
		set_interrupts_on(false);
	}
}

void
hosted_interrupts_start(void)
{
	hosted_table->fault_entry((unsigned long)hosted_fault_entry);
	hosted_table->interrupt_entry((unsigned long)hosted_interrupt_entry,
	    (unsigned long)hosted_interrupt_on, (unsigned long)hosted_interrupt_out,
	    (unsigned long)hosted_interrupt_flags, (unsigned long)hosted_interrupt_return);
}

boolean_t
ml_get_interrupts_enabled(void)
{
	return hosted_stack_end()->interrupts_on != 0;
}

boolean_t
ml_set_interrupts_enabled(boolean_t enable)
{
	boolean_t istate = ml_get_interrupts_enabled();

	assert(get_interrupt_level() ? (enable == FALSE) : TRUE);

	set_interrupts_on(enable);
	if (enable && (waits() || preemption_is_due())) {
		take_and_preempt(0);
	}
	return istate;
}

void
kernel_preempt_check(void)
{
	assert(get_preemption_level() == 0);

	if (ml_get_interrupts_enabled() && (waits() || preemption_is_due())) {
		take_and_preempt(0);
	}
}

void
hosted_pause(void)
{
	__builtin_ia32_pause();
	/* On the stack the kernel starts on, the host does not bring what this one may wait for. */
	if (ml_get_interrupts_enabled() && (waits() || preemption_is_due())) {
		take_and_preempt(0);
	}
}

void
hosted_timer_now(void)
{
	assert(ml_get_interrupts_enabled());
	take_and_preempt(HOSTED_IRQ_TIMER);
}

void
hosted_wait(void)
{
	assert(!ml_get_interrupts_enabled());
	hosted_table->idle();
	(void)ml_set_interrupts_enabled(TRUE);
}
