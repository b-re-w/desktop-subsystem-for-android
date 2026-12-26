/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_PASS_H
#define _ASM_HOSTED_PASS_H

/*
 * Calls of a guest process that the host's kernel carries out itself, where it does
 * (kernel/pass.c). Each is nothing where it does not.
 */

#include <linux/types.h>

struct cgroup;
struct mm_struct;
struct pt_regs;
struct task_struct;

/* Before the thread runs its code again: what it was given still holds, or it goes. */
void hosted_pass_enter(void);
/* Around a call this kernel carries out for the thread: what the call may change. */
void hosted_pass_before(struct pt_regs *regs, unsigned long number);
void hosted_pass_after(struct pt_regs *regs, unsigned long number);
/*
 * membarrier() with these arguments, which the host's kernel carries out, as it runs every
 * thread: whether this kernel saw the call because it registers the process, or because
 * something follows the thread's calls.
 */
long hosted_pass_barrier(const unsigned long *arguments);
/* A task is made by `current`, with clone's `flags`. */
void hosted_pass_clone(struct task_struct *task, unsigned long flags);
/*
 * The thread's call `number` with `arguments`, where the host's kernel holds what it is about: a
 * futex, whose waiters are in the host's queues, and a time the host's own function asked for.
 * True when it was carried out so, with what it returns in `result` (kernel/pass_here.c).
 */
bool hosted_pass_here(struct pt_regs *regs, unsigned long number,
		      const unsigned long *arguments, long *result);
/* The address space ends: what it was given goes with it. */
void hosted_pass_end(struct mm_struct *mm);

struct super_block;
/* The folder of the host that `sb` has was taken away: no process calls on its files any more. */
void hosted_pass_forget(struct super_block *sb);

struct file;
/* Whether `file` is a file of a host folder (fs/folder.c), and the host's number for it. */
bool hosted_folder_open(struct file *file, unsigned long *open);

/*
 * The thread's call `number` on `file`, a file of the host's GPU whose host number is `object`,
 * is made again by the host's kernel: the descriptor passes with `rights`, and with the request
 * `command` (0 for none). The call then returns -ERESTARTNOINTR. False when it cannot pass: a
 * thread whose every call comes here, or one whose filters may refuse the call.
 */
bool hosted_pass_device(struct file *file, unsigned long object, unsigned long rights,
			unsigned int command, unsigned long number);

/*
 * The thread's call `number` on the host GPU's object `object`, with `first` and `second` after
 * its descriptor, made once by the host's process of the thread (kernel/device.c), for a call
 * that does not pass. What it returned.
 */
long hosted_device_carry(unsigned long object, unsigned long number, unsigned long first,
			 unsigned long second);

/*
 * Copies `count` bytes between the kernel's `kernel` and `address` of the area `vma`, where a guest
 * process has a device's memory: to the device with `write`. The kernel has no page of such an
 * area, so the host maps the bytes in the kernel's process for the copy (kernel/device.c). False
 * when the area is no such one, or the bytes were not all copied. The caller holds the lock of the
 * area's address space.
 */
struct vm_area_struct;
bool hosted_device_bytes(struct vm_area_struct *vma, unsigned long address, void *kernel,
			 unsigned long count, bool write);

/*
 * The current task waits for the threads of its process as `until` says (HOSTED_SPACE_*), holding no
 * processor (kernel/guest.c). False when it was killed meanwhile.
 */
bool hosted_space_wait(unsigned long until);

/*
 * The file of the thread's descriptor `fd`, held, when it is an object of the host's GPU, whose
 * host number goes to `object` (kernel/device.c); NULL for any other.
 */
struct file *hosted_device_file(int fd, unsigned long *object);

/*
 * The current thread, which the host let go, asked for something again: the task waits for
 * that holding no processor (kernel/guest.c).
 */
void hosted_guest_away(void);
/* As hosted_guest_away, but the thread is taken back only for a signal, as a call that sleeps is. */
void hosted_guest_away_interruptible(void);
/*
 * The time of a thread that was let go (kernel/ran.c). From hosted_going_away() on the current task
 * waits for its thread, and does nothing else until hosted_ran_away() says that the thread ran for
 * `own` nanoseconds in its own code and for `host` in the host's kernel meanwhile: they are counted
 * as its time.
 */
void hosted_going_away(void);
void hosted_ran_away(u64 own, u64 host);
/*
 * Counts what such threads ran until now, for whoever is about to read a time: that of `task`, those
 * of its process, or those of every process, and with `within` only those in that cgroup. Nothing is
 * done where no thread is let go. `task` is held, or the caller is in an RCU section. They may ask
 * the host for each thread, so nothing that another task spins for is held.
 */
void hosted_look_thread(struct task_struct *task);
void hosted_look_process(struct task_struct *task);
void hosted_look_all(struct cgroup *within);
/* What was counted so on processor `cpu` since the start, in nanoseconds. */
u64 hosted_ran_on(int cpu);
/* Before the pressure of the whole guest is read: what let-go threads did is work (kernel/pressure.c). */
#ifdef CONFIG_PSI
void hosted_look_pressure(void);
#else
static inline void hosted_look_pressure(void) { }
#endif

/*
 * Limits on processor time of processes whose threads the host lets go (kernel/limits.c). For a
 * process with none each is a look at what Linux keeps of its limits.
 */
/* Before the current thread runs its code, with interrupts on. */
void hosted_limits_prepare(void);
/*
 * Just before it does, with interrupts off: the host rings in time. True when there is something
 * to do first, a signal or what hosted_limits_prepare() does.
 */
bool hosted_limits_enter(void);
/* Whether the current thread, or its process, has a limit on what it runs. */
bool hosted_limited(void);
/* `task` ran for `ran` while it was let go, which was counted. Under its runqueue's lock. */
void hosted_limits_ran(struct task_struct *task, u64 ran);
/* The same was counted of the current thread, and a limit may be reached. */
void hosted_limits_due(void);
/* The current thread is back, and its time is counted. */
void hosted_limits_back(void);
/* From the tick, and from the interrupt that says that the host rang. */
void hosted_limits_tick(void);
void hosted_limits_rung(void);
/*
 * `task` is to look at its limits again before it runs its code: its thread is taken back if it was
 * let go.
 */
void hosted_limits_call_back(struct task_struct *task);

/* What cgroups may use of the processors (kernel/quota.c). */
struct rq;
#ifdef CONFIG_CFS_BANDWIDTH
/* Whether a cgroup of the current task may not use all there is. */
bool hosted_quota(void);
/* The current thread ran for `ran` while it was let go. Under the lock of its runqueue, `rq`. */
void hosted_quota_ran(struct rq *rq, u64 ran);
#else
static inline bool hosted_quota(void) { return false; }
static inline void hosted_quota_ran(struct rq *rq, u64 ran) { }
#endif
/*
 * Just before the host may let the current thread go, with interrupts off: the host rings in time for
 * its cgroups' share. False when hosted_quota_prepare(), with interrupts on, is to come first.
 */
bool hosted_quota_enter(void);
void hosted_quota_prepare(void);
/* Whether `clock` is one of processor time: not one of a device's, which is negative too. */
bool hosted_is_cpu_clock(clockid_t clock);
/* The current task's process ends, or goes on with another program: the host rings no more. */
void hosted_limits_end(void);

struct futex_vector;
/* The same, and also once a wake found one of the `count` futexes the task is queued on. */
void hosted_guest_away_queued(struct futex_vector *queued, unsigned int count);

/*
 * A signal broke off the wait on a futex the host's kernel carried out for the current thread,
 * whose registers are `regs`: what restart_syscall goes on with, until `until` nanoseconds on the
 * host's clock the call names.
 */
void hosted_pass_wait_broken(struct pt_regs *regs, unsigned long until);

/*
 * Brings the memory of the current process from `at` on, `length` bytes, so that the host's kernel
 * can use it in the way `access` says (HOSTED_ACCESS_*) for the thread. False when the process has
 * none to use so.
 */
bool hosted_pass_bring(unsigned long at, unsigned long length, unsigned int access);

#endif
