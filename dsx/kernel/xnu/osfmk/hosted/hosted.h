/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the rest of the kernel calls of the machine layer for a host program.
 */
#ifndef _HOSTED_HOSTED_H_
#define _HOSTED_HOSTED_H_

#include <stdarg.h>
#include <stdint.h>
#include <mach/boolean.h>
#include <mach/kern_return.h>
#include <sys/cdefs.h>
#include "host_numbers.h"

struct hosted_host;

__BEGIN_DECLS

/* What the host gave the kernel at its entry (host_table.h). */
extern const struct hosted_host *hosted_table;

/*
 * What the kernel ends the host process with. All but the last are every guest kernel's
 * (dsx/process/exit_code.rs).
 */
#define HOSTED_EXIT_HALTED      0
#define HOSTED_EXIT_PANIC       2
#define HOSTED_EXIT_RESTARTED   7
#define HOSTED_EXIT_NOT_YET     64

/* Says that the kernel came to a part of the machine layer that is not written, and ends. */
extern void hosted_not_yet(const char *what) __attribute__((noreturn, cold));

/* Writes the panic's message and ends. */
extern void hosted_panic(const char *format, va_list *arguments) __attribute__((noreturn, cold));

/*
 * Before the last words, and after them. The first lets one processor through and stops the others
 * that come. The second stops those that still run and ends the host process with `code`.
 */
extern void hosted_ending(void) __attribute__((cold));
extern void hosted_end(int code) __attribute__((noreturn, cold));

/* Ends the kernel from a thread, when nothing of it is needed any more. */
extern void hosted_power(int code) __attribute__((noreturn, cold));

/*
 * Goes on in the host's program when this code runs in the compartment of a guest's program. That
 * compartment runs its own thread alone, so a processor leaves it before it takes another thread.
 */
extern void hosted_go_outside(void);

/* Tells the host where the kernel's own code takes an interrupt. Before interrupts are first on. */
extern void hosted_interrupts_start(void);

/* A processor waits for an interrupt with nothing to run, and takes it. */
extern void hosted_wait(void);

/*
 * A processor waits for the one that holds a lock to say that it is free. Interrupts are off. They
 * are on when it returns if `enable` is set.
 */
extern void hosted_wait_for_lock(boolean_t enable);

/* One turn of a loop that waits for another processor. */
extern void hosted_pause(void);

/* Has the processor do what its timer's interrupt does. Interrupts are on. */
extern void hosted_timer_now(void);

/* A processor stops for good. */
extern void hosted_stop(void) __attribute__((noreturn));

/* How many processors the host has for the kernel, as many of them as the kernel can have. */
extern unsigned int hosted_processors(void);

/* Tells the kernel of all processors and starts them. On the first one, in a thread. */
extern void hosted_processors_start(void);

/* Starts one that the kernel knows. It runs when it says so (processor_wait_for_start()). */
extern kern_return_t hosted_processor_start(int cpu);

/*
 * Says what the kernel has of the host at the end of its start: memory, processors and the time.
 * In a thread with interrupts on, which is bound to the first processor before and after.
 */
extern void hosted_report(void);

/* Nanoseconds since the kernel's start. */
extern uint64_t hosted_time(void);

/* Nanoseconds since 1970 began in UTC, by the host's clock. It moves when that is set. */
extern uint64_t hosted_wall_clock(void);

/* Gives the kernel the answers of the extensions that know about signatures. */
extern void hosted_signatures_register(void);

/* The host said that the processor's counter may or may not be used from now on. */
extern void hosted_time_changed(void);

/* Text for whoever reads the host process's output, with no lock and no console. */
extern void hosted_print(const char *text);

__END_DECLS

#endif /* _HOSTED_HOSTED_H_ */
