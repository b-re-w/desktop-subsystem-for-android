/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the kernel keeps for a thread that runs a program: the host's number for it, and its way into
 * the kernel's code in the program's own compartment (hosted_door.c).
 */
#ifndef _HOSTED_HOSTED_DOOR_H_
#define _HOSTED_HOSTED_DOOR_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <mach/mach_types.h>
#include <mach/vm_types.h>
#include <mach/thread_status.h>
#include <sys/cdefs.h>
#include <hosted/hosted.h>

/* The registers as the host writes them down, in the order every guest's kernel has them. */
struct hosted_registers {
	uint64_t r15, r14, r13, r12, rbp, rbx, r11, r10, r9, r8, rax, rcx, rdx, rsi, rdi;
	uint64_t number;                /* a system call's, where the host says that there was one */
	uint64_t rip, cs, rflags, rsp, ss;
};

/* What guest_run and guest_registers take and give: those, and where FS and GS begin. */
struct hosted_all_registers {
	struct hosted_registers general;
	uint64_t fs_base, gs_base;
};
_Static_assert(sizeof(struct hosted_all_registers) == HOSTED_REGISTERS * sizeof(uint64_t),
    "the host's words for the registers are others");

/* Why a thread left its program: the host's words for it, in the order the host writes them. */
struct hosted_left {
	unsigned long reason;           /* HOSTED_LEFT_* */
	unsigned long address;
	unsigned long detail;
	unsigned long until;
};

/*
 * What the host and the thread's way in write of where the thread is, and of the registers that its code
 * had when it left the compartment. The words are the host's, for every guest's kernel the same.
 */
struct hosted_door {
	uint32_t state;                 /* HOSTED_DOOR_* */
	uint32_t taken;
	unsigned long words[HOSTED_DOOR_WORDS];
	unsigned long back;
	/* It left only because the processor does not say how its counter goes with the host's. */
	unsigned long clock;
	/* It has or waits for the lock of its program's queue of changes, and gets no more memory shown. */
	uint32_t turn;
	/* It is to leave before its program goes on, as the call took something of its memory away. */
	uint32_t owes;
	/* A host that is made to be measured writes here when the program last went on, and last left. */
	unsigned long resumed, left;
};
_Static_assert(offsetof(struct hosted_door, turn) == HOSTED_DOOR_TURN,
    "the host looks elsewhere for whether a thread has the lock of its queue");

/* The host makes this word empty as a thread comes in, this far behind the end of its registers. */
#define HOSTED_DOOR_NOTE        (HOSTED_DOOR_STACK - 8 * HOSTED_STACK_NOTE)

/*
 * One for each thread that runs a program, in a page of its own: the host reaches it by its place in
 * the kernel's memory, and the pages of a larger piece of memory need not follow each other there. The
 * address used is therefore the direct map's.
 *
 * The thread comes in with its stack pointer at the end of `registers`. That is not its kernel stack,
 * as this kernel's threads give theirs away while they wait: `stack` says which one it has now.
 */
struct hosted_thread {
	uint64_t small_stack[10];       /* what the way in pushes below the registers */
	struct hosted_registers registers;
	uint64_t stack;                 /* where the kernel's code begins on the thread's kernel stack */
	void *processor;                /* the cpu_data_t of the processor that runs it */
	struct hosted_door door;

	unsigned long number;           /* the host's for the thread, 0 when it has none */
	unsigned long space;            /* the program's memory it was opened for (pm_space) */
	void *page;                     /* the vm_page_t that this is in */
	uint64_t fs_base;               /* where the program's FS begins */
	uint64_t dr6;                   /* what the processor said of the last debug exception */
	/* FS or GS begins elsewhere than the thread left with: it cannot go on by itself. */
	volatile bool changed;
	volatile bool debug_changed;    /* the same of its breakpoints */
	/* It goes on without a look at what is pending, as its program asks for that itself soon. */
	bool lets_be;
	/* The calls it made in its compartment, how often it left that before it was through, and its other calls. */
	uint64_t came, went, outside;

	uint8_t until_note[];
};
/* The kernel's functions need the end of the registers to be 8 behind a multiple of 16. */
_Static_assert((offsetof(struct hosted_thread, registers) + sizeof(struct hosted_registers)) % 16 == 8,
    "the registers end where the kernel's functions cannot begin");
_Static_assert(offsetof(struct hosted_thread, registers) + sizeof(struct hosted_registers) +
    HOSTED_DOOR_NOTE >= sizeof(struct hosted_thread), "the host's empty word is in the middle of this");
#define HOSTED_THREAD_SIZE      4096
_Static_assert(offsetof(struct hosted_thread, registers) + sizeof(struct hosted_registers) +
    HOSTED_DOOR_NOTE + 8 <= HOSTED_THREAD_SIZE, "the host's empty word is behind this");

/*
 * How much of the thread's kernel stack is left to hosted_to_program(), which stands there while the
 * program runs, from the stack's own end. The code in the compartment begins below. It is a multiple of 16.
 */
#define HOSTED_LOOP_ROOM        2048

__BEGIN_DECLS

/* Whether this code runs in a program's compartment, in ring 0. It may leave after any instruction. */
static inline __attribute__((always_inline)) bool
hosted_is_inside(void)
{
	unsigned int ring;

	__asm__ volatile ("movl %%cs, %0" : "=r" (ring));
	return (ring & 3) == 0;
}

/*
 * The host's thread for a program's thread, which runs the program's code in its compartment. The first
 * makes one for the current thread when it has none for its memory, and returns false when the host
 * cannot. The second ends it, and the third what the kernel keeps as well.
 */
extern bool hosted_thread_open(thread_t thread);
extern void hosted_thread_close(thread_t thread);
extern void hosted_thread_free(thread_t thread);
/* In hosted_program.c: waits until the thread the host only began to make is there, and says whether it is. */
extern bool hosted_thread_begins(struct hosted_thread *hosted);
/* Whether it has one, for the memory that it uses now. */
extern bool hosted_thread_is_open(thread_t thread);

/* Where the program's FS or GS begins, or its breakpoints, are to be others when it goes on. */
extern void hosted_thread_changed(thread_t thread);
extern void hosted_thread_debug_changed(thread_t thread);
/* What the processor said of the last debug exception of the thread, as the bits of DR6. */
extern unsigned long hosted_thread_debug(thread_t thread);

/*
 * The parts `parts` (the bits of XCR0) of the thread's floating point and vector registers, from the host to
 * the `size` bytes at `area`, or with `give` from there to the host. The area is as XSAVE writes it, or as
 * FXSAVE when it has no room for a header. False when the host has no thread for it, or did not take them.
 * The thread does not run meanwhile. It waits for memory.
 */
extern bool hosted_thread_vectors(thread_t thread, void *area, vm_size_t size, uint64_t parts, bool give);
/* In i386/fpu.c: whether what the kernel has of these registers is what the program is to have, and gives it. */
extern bool hosted_vectors_owed(thread_t thread);
extern bool hosted_vectors_give(thread_t thread);

/* The kernel's work for a program's thread, which begins with interrupts off. */

/* What is done first, whatever the thread came for. */
extern void hosted_begins(thread_t thread);
/* What a call asks for. It ends in thread_exception_return(). */
extern void hosted_call(x86_saved_state_t *state) __attribute__((noreturn));
/* A touch of memory: `access` is HOSTED_ACCESS_*. Interrupts are on afterwards. */
extern void hosted_touch(x86_saved_state_t *state, uint64_t address, unsigned long access);
/* The program was stopped for an interrupt, which is taken. Interrupts are off afterwards. */
extern void hosted_broken_off(thread_t thread, x86_saved_state_t *state);
/* In hosted_interrupts.c: what waits for the processor, as an interrupt of the program at these registers. */
extern void hosted_take_from_program(const x86_saved_state64_t *registers);
/* Whether something is to be done before the program goes on, all of it in the host's process. */
extern bool hosted_thread_owes(thread_t thread);

extern void hosted_registers_from(x86_saved_state_t *state, const struct hosted_registers *from);
extern void hosted_registers_to(struct hosted_registers *to, const x86_saved_state_t *state);

/*
 * The thread's code left the compartment in the middle of its work, with interrupts on or not: this goes
 * on there, and does not return. It returns true when only the way back to the program was left, and false
 * when the thread left nothing the kernel can go on with.
 */
extern bool hosted_went_outside(thread_t thread, bool interrupts_on);

/* The end of the kernel's work in a compartment. It returns when the code is in the host's process. */
extern void hosted_door_ends(void);

/*
 * Copies from or to the memory of the current thread's program, where the program's compartment shows it to
 * the kernel. How many bytes are done: none outside of it. What is left has to be done the other way.
 */
extern vm_size_t hosted_window_bytes(vm_map_t map, vm_map_offset_t other, void *kernel,
    vm_size_t length, bool write);
/* The same for 4 or 8 bytes at a multiple of that, in one access. */
extern bool hosted_window_one(vm_map_t map, vm_map_offset_t other, void *kernel, vm_size_t length,
    bool write);

/* Sends `bit` (HOSTED_IRQ_*) to a processor: by the host, or from a compartment by a ring when it sleeps. */
extern void hosted_send(int cpu, unsigned long bit);

/* The counter cannot be read here now: the host is to say how it goes, and the code goes on outside. */
extern void hosted_counter_unknown(void);

/* The processor forgets what it read of the kernel's tables, where it reads any. */
extern void hosted_tables_forget(void);

/* In hosted_program.c: threads that the host let go of have asked for something. In an interrupt. */
extern void hosted_programs_came(void);
/* In hosted_program.c: something of the host's ended the processes of programs. In an interrupt. */
extern void hosted_programs_gone(void);

/* What programs' threads did, for whoever reads the host process's output. */
extern void hosted_programs_report(void);

__END_DECLS

#endif /* _HOSTED_HOSTED_DOOR_H_ */
