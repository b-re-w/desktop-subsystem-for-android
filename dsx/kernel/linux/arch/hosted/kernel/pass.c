// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Calls of a guest process that the host's kernel carries out itself, on a host whose kernel
 * is Linux (hosted_host->passes). This kernel checks, and the host's kernel executes: a call
 * passes only when it uses nothing but what this kernel has already granted. The host's
 * process for the guest process decides each call by a table of rights per descriptor, and
 * this file keeps that table true.
 *
 * A descriptor passes after this kernel carried out a read or a write on it that names its place,
 * and its checks allowed it (rw_verify_area, and in it security_file_permission, SELinux's). One
 * that is only read or written at its position never does: nothing would pass there. The host's
 * process then holds the host's own file behind it at the same number, with the rights the
 * open file has. Only a file of a host folder (fs/folder.c) has such a file, and only reads
 * and writes at a place the call names pass for it: its position is this kernel's.
 *
 * Rights hold only while what the checks depended on is as it was, and go when it changes:
 * - the number names another file, or none (close, dup2, exec, a table shared or unshared),
 *   which is looked at each time a thread goes back to its code (hosted_pass_enter);
 * - the thread's credentials, or the SELinux policy or its enforcing: SELinux decides a read
 *   or a write again only then (selinux_file_permission), and so does this;
 * - something watches the file system (inotify, fanotify, dnotify), whose events of reads and
 *   writes this kernel sends;
 * - RLIMIT_FSIZE is set, which this kernel checks a write against.
 * A folder's files have no extended attributes, so a file's own label never changes.
 *
 * A thread whose calls something follows lets none of them pass: a debugger, the audit of
 * system calls, and its own seccomp filters for the calls they may refuse (pass_judge says
 * which). A process in a time namespace of its own has another monotonic clock than the host, so
 * its calls that read that clock, and those that wait on a futex until a time on it, come here
 * too. A call on a futex that came here goes on in the host's queues all the same, so that one
 * queue holds all who wait (pass_here.c).
 * The descriptor table is the process's, and the futex queues, the monotonic clock and
 * the scheduler are the host's, so no fact has two owners. Barriers (membarrier) are the host's
 * as well; what a process registered itself with for them is kept here for the processes it
 * makes, which the host cannot know (hosted_pass_barrier).
 */

#include <linux/bitops.h>
#include <linux/cred.h>
#include <linux/fdtable.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/fsnotify.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/notifier.h>
#include <linux/nsproxy.h>
#include <linux/resource.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/seccomp.h>
#include <linux/security.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/time_namespace.h>
#include <linux/uaccess.h>
#include <linux/xarray.h>
#include <uapi/linux/filter.h>
#include <uapi/linux/membarrier.h>
#include <uapi/linux/prctl.h>

#include <asm/host.h>
#include <asm/host_table.h>
#include <asm/pass.h>
#include <asm/syscall.h>
#include <asm/processor.h>
#include <asm/unistd.h>
#include <asm/wraps_call.h>

/* One descriptor whose calls pass, and what its rights were given for. */
struct pass_record {
	/* Held, so that another file at the same place is never taken for this one. */
	struct file *file;
	const struct cred *cred;
	/* HOSTED_PASS_*; 0 once taken away, until a thread of the process closes it. */
	unsigned long rights;
};

/* What one address space was given. */
struct hosted_passes {
	spinlock_t lock;
	/* The host's name for the address space. */
	unsigned long space;
	/* The descriptor table the records are numbers of. */
	struct files_struct *files;
	/* struct pass_record, by descriptor. */
	struct xarray records;
	/* Among every address space that was given any. */
	struct list_head all;
};

static LIST_HEAD(passing);
static DEFINE_SPINLOCK(passing_lock);

/*
 * Counts the changes that take every right away: a new SELinux policy or enforcing, a new watch
 * of a file system, and a folder of the host that goes. A right is only given when the count is what it was when the call
 * that showed it began.
 */
static atomic_long_t changes = ATOMIC_LONG_INIT(0);

static bool passes(void)
{
	return hosted_host->passes;
}

/* The calls of an open file that may pass, as its open file and this kernel's limits stand. */
static unsigned long rights_of(struct file *file)
{
	struct inode *inode = file_inode(file);
	unsigned long rights = 0;

	if (!S_ISREG(inode->i_mode) || fsnotify_sb_has_watchers(inode->i_sb))
		return 0;
	if ((file->f_mode & (FMODE_READ | FMODE_PREAD)) == (FMODE_READ | FMODE_PREAD))
		rights |= HOSTED_PASS_READ_AT;
	/*
	 * A write that this kernel ends at the file's end (O_APPEND), or waits on the disk for
	 * (O_SYNC, O_DSYNC), is its own, as is one that RLIMIT_FSIZE may stop.
	 */
	if ((file->f_mode & (FMODE_WRITE | FMODE_PWRITE)) == (FMODE_WRITE | FMODE_PWRITE) &&
	    !(file->f_flags & (O_APPEND | O_DSYNC | __O_SYNC | O_DIRECT)) && !IS_APPEND(inode) &&
	    !IS_IMMUTABLE(inode) && rlimit(RLIMIT_FSIZE) == RLIM_INFINITY)
		rights |= HOSTED_PASS_WRITE_AT;
	return rights;
}

static void record_free(struct pass_record *record)
{
	fput(record->file);
	put_cred(record->cred);
	kfree(record);
}

/* Takes the descriptor's rights away now; a thread of the process closes it later. */
static void take_away(struct hosted_passes *given, unsigned long fd, struct pass_record *record)
{
	if (!record->rights)
		return;
	record->rights = 0;
	hosted_host->pass_rights(given->space, fd, 0);
}

/* Takes away the rights and the host's descriptor, as guest thread `thread` runs on. */
static void drop(struct hosted_passes *given, unsigned long thread, unsigned long fd,
		 struct pass_record *record)
{
	take_away(given, fd, record);
	hosted_host->pass_close(thread, fd);
	xa_erase(&given->records, fd);
	record_free(record);
}

/* Takes away every right of every address space for which `unfit` holds. */
static void take_away_where(bool (*unfit)(struct pass_record *record, unsigned long arg),
			    unsigned long arg)
{
	struct hosted_passes *given;
	struct pass_record *record;
	unsigned long fd;

	atomic_long_inc(&changes);
	spin_lock(&passing_lock);
	list_for_each_entry(given, &passing, all) {
		spin_lock(&given->lock);
		xa_for_each(&given->records, fd, record)
			if (record->rights && unfit(record, arg))
				take_away(given, fd, record);
		spin_unlock(&given->lock);
	}
	spin_unlock(&passing_lock);
}

static bool every(struct pass_record *record, unsigned long arg)
{
	return true;
}

static bool in_file_system(struct pass_record *record, unsigned long arg)
{
	return file_inode(record->file)->i_sb == (struct super_block *)arg;
}

void hosted_pass_forget(struct super_block *sb)
{
	if (passes())
		take_away_where(in_file_system, (unsigned long)sb);
}

static bool watched(struct pass_record *record, unsigned long arg)
{
	return fsnotify_sb_has_watchers(file_inode(record->file)->i_sb);
}

/* SELinux decides every read and write again: so are the rights. */
static int policy_changed(struct notifier_block *block, unsigned long event, void *data)
{
	if (event == LSM_POLICY_CHANGE)
		take_away_where(every, 0);
	return NOTIFY_DONE;
}

static struct notifier_block policy_block = {
	.notifier_call = policy_changed,
};

static int __init pass_init(void)
{
	if (passes())
		register_blocking_lsm_notifier(&policy_block);
	return 0;
}
core_initcall(pass_init);

/* The address space's record, made when its first descriptor passes. */
static struct hosted_passes *passes_of(struct mm_struct *mm)
{
	struct hosted_passes *given = READ_ONCE(mm->context.passes);
	struct hosted_passes *made;

	if (given)
		return given;
	made = kzalloc(sizeof(*made), GFP_KERNEL);
	if (!made)
		return NULL;
	spin_lock_init(&made->lock);
	made->space = mm->context.space;
	made->files = current->files;
	xa_init(&made->records);
	given = cmpxchg(&mm->context.passes, NULL, made);
	if (given) {
		kfree(made);
		return given;
	}
	spin_lock(&passing_lock);
	list_add(&made->all, &passing);
	spin_unlock(&passing_lock);
	return made;
}

/*
 * Whether the calling thread's descriptor table is its process's alone, and its address space
 * too: a table that another process shares (clone with CLONE_FILES and not CLONE_VM), or an
 * address space a process made by vfork shares, may change where this process never looks.
 */
static bool alone(void)
{
	int threads = get_nr_threads(current);

	return atomic_read(&current->files->count) <= threads &&
	       atomic_read(&current->mm->mm_users) <= threads;
}

/* The thread's last call named a place in descriptor `fd`, and this kernel allowed it. */
static void grant(unsigned long fd)
{
	struct thread_struct *thread = &current->thread;
	struct hosted_passes *given;
	struct pass_record *record, *had;
	unsigned long open, rights;
	struct file *file;

	if (fd > INT_MAX || !alone())
		return;
	file = fget(fd);
	if (!file)
		return;
	rights = hosted_folder_open(file, &open) ? rights_of(file) : 0;
	given = rights ? passes_of(current->mm) : NULL;
	record = given ? kmalloc(sizeof(*record), GFP_KERNEL) : NULL;
	if (!record) {
		fput(file);
		return;
	}
	record->file = file;
	record->cred = get_current_cred();
	record->rights = rights;
	spin_lock(&given->lock);
	had = xa_load(&given->records, fd);
	/* What the check said no longer holds, or the table is being looked at again first. */
	if (atomic_long_read(&changes) != thread->pass_changes || given->files != current->files)
		goto out;
	if (had && had->file == file && had->cred == record->cred) {
		if (had->rights != rights) {
			had->rights = rights;
			hosted_host->pass_rights(given->space, fd, rights);
		}
		goto out;
	}
	if (had)
		take_away(given, fd, had);
	/* The host's descriptor takes the place of the one it had there, if any. */
	if (hosted_host->pass_file(thread->guest, fd, open, rights))
		goto out;
	if (xa_is_err(xa_store(&given->records, fd, record, GFP_ATOMIC))) {
		hosted_host->pass_rights(given->space, fd, 0);
		goto out;
	}
	if (had)
		record_free(had);
	record = NULL;
out:
	spin_unlock(&given->lock);
	if (record)
		record_free(record);
}

/*
 * Descriptor `fd` is the host GPU's `file` (kernel/device.c), whose host number is `object`: it
 * passes with `rights`, and the request `command` with it (0 for none). False when it does not.
 */
static bool grant_device(unsigned long fd, struct file *file, unsigned long object,
			 unsigned long rights, unsigned int command)
{
	struct thread_struct *thread = &current->thread;
	struct hosted_passes *given;
	struct pass_record *record, *had;
	struct file *now;
	bool done = false;

	if (fd > INT_MAX || !alone())
		return false;
	now = fget(fd);
	if (now != file) {
		if (now)
			fput(now);
		return false;
	}
	given = passes_of(current->mm);
	record = given ? kmalloc(sizeof(*record), GFP_KERNEL) : NULL;
	if (!record) {
		fput(now);
		return false;
	}
	record->file = now;
	record->cred = get_current_cred();
	record->rights = rights;
	spin_lock(&given->lock);
	had = xa_load(&given->records, fd);
	if (atomic_long_read(&changes) != thread->pass_changes || given->files != current->files)
		goto out;
	if (had && had->file == now && had->cred == record->cred && had->rights) {
		if ((had->rights & rights) != rights) {
			had->rights |= rights;
			hosted_host->pass_rights(given->space, fd, had->rights);
		}
		done = true;
		goto request;
	}
	if (had)
		take_away(given, fd, had);
	if (hosted_host->pass_device(thread->guest, fd, object, rights))
		goto out;
	if (xa_is_err(xa_store(&given->records, fd, record, GFP_ATOMIC))) {
		hosted_host->pass_rights(given->space, fd, 0);
		goto out;
	}
	if (had)
		record_free(had);
	record = NULL;
	done = true;
request:
	/* A process's table of requests that is full lets no other pass. */
	if (command && !hosted_host->pass_command(given->space, fd, command))
		done = false;
out:
	spin_unlock(&given->lock);
	if (record)
		record_free(record);
	return done;
}

bool hosted_pass_device(struct file *file, unsigned long object, unsigned long rights,
			unsigned int command, unsigned long number)
{
	struct thread_struct *thread = &current->thread;

	/*
	 * A thread whose every call comes here, or this call, would make it again here, for ever:
	 * the call is made once by the host's process of the thread instead.
	 */
	if (!passes() || thread->pass_all || number >= HOSTED_NARROWED_WORDS * BITS_PER_LONG ||
	    test_bit(number, thread->pass_narrowed))
		return false;
	/* Held until the call is made again, which may be after the file's descriptor closed. */
	thread->pass_device = get_file(file);
	thread->pass_object = object;
	thread->pass_device_rights = rights;
	thread->pass_command = command;
	return true;
}

/*
 * The call on a file of the host's GPU is made again, where the host's kernel carries it out.
 * True when it is.
 */
static bool pass_device_again(struct pt_regs *regs, unsigned long number)
{
	struct thread_struct *thread = &current->thread;
	struct file *file = thread->pass_device;
	unsigned long arg[6];
	bool again;

	thread->pass_device = NULL;
	if (syscall_get_return_value(current, regs) != -ERESTARTNOINTR) {
		fput(file);
		return false;
	}
	/* The arguments as the call had them: its result has taken the place of one on ARM64. */
	syscall_get_arguments(current, regs, arg);
	again = !test_bit(number, thread->pass_narrowed) &&
		grant_device(arg[0], file, thread->pass_object, thread->pass_device_rights,
			     thread->pass_command);
	if (!again) {
		/*
		 * It cannot pass (the process's table is full, or the descriptor is above those
		 * that pass): the host's process of the thread makes it once, for this call.
		 */
		syscall_set_return_value(current, regs, 0,
					 hosted_device_carry(thread->pass_object, number, arg[1],
							     arg[2]));
		fput(file);
		return false;
	}
	fput(file);
	hosted_call_again(false);
	return true;
}

/* Takes away every write at a place of `mm`: RLIMIT_FSIZE limits them now. */
static void limit_writes(struct mm_struct *mm)
{
	struct hosted_passes *given = READ_ONCE(mm->context.passes);
	struct pass_record *record;
	unsigned long fd;

	if (!given)
		return;
	spin_lock(&given->lock);
	xa_for_each(&given->records, fd, record) {
		if (record->rights & HOSTED_PASS_WRITE_AT) {
			record->rights &= ~HOSTED_PASS_WRITE_AT;
			hosted_host->pass_rights(given->space, fd, record->rights);
		}
	}
	spin_unlock(&given->lock);
}

/* RLIMIT_FSIZE of the process `pid` was set (0: the caller's own). */
static void limit_set(pid_t pid)
{
	struct task_struct *task;
	struct mm_struct *mm;

	if (!pid || pid == task_tgid_vnr(current)) {
		limit_writes(current->mm);
		return;
	}
	task = find_get_task_by_vpid(pid);
	if (!task)
		return;
	mm = get_task_mm(task);
	put_task_struct(task);
	if (!mm)
		return;
	limit_writes(mm);
	mmput(mm);
}

/* A seccomp filter as the thread gave it: its instructions, as many as `length`. */
struct pass_filter {
	unsigned long length;
	struct sock_filter code[];
};

/* Copies the filter the thread names at `user`. NULL when there is none to copy. */
static struct pass_filter *filter_copy(unsigned long user)
{
	struct sock_fprog program;
	struct pass_filter *copy;

	if (copy_from_user(&program, (void __user *)user, sizeof(program)) || !program.len ||
	    program.len > BPF_MAXINSNS)
		return NULL;
	copy = kmalloc(struct_size(copy, code, program.len), GFP_KERNEL);
	if (!copy)
		return NULL;
	copy->length = program.len;
	if (copy_from_user(copy->code, program.filter, program.len * sizeof(copy->code[0]))) {
		kfree(copy);
		return NULL;
	}
	return copy;
}

/* Has the thread, and with `all_threads` every thread of its process, send `narrowed` here. */
static void narrow(unsigned long *narrowed, bool all, bool all_threads)
{
	struct thread_struct *thread = &current->thread;
	struct task_struct *other;
	int word;

	for (word = 0; word < HOSTED_NARROWED_WORDS; word++)
		thread->pass_narrowed[word] |= narrowed[word];
	thread->pass_all |= all;
	if (all_threads) {
		/* The host narrows the threads itself: each keeps what its filters are. */
		rcu_read_lock();
		for_each_thread(current, other) {
			for (word = 0; word < HOSTED_NARROWED_WORDS; word++)
				other->thread.pass_narrowed[word] |= narrowed[word];
			other->thread.pass_all |= all;
		}
		rcu_read_unlock();
	}
	hosted_host->pass_narrow(thread->guest, narrowed, all ? HOSTED_NARROW_ALL : 0, all_threads);
	/*
	 * No thread makes a call that the filter refuses once the call that set it returned. One that does
	 * not leave its code keeps only this task, which is of its own process, until that is killed.
	 */
	if (all_threads)
		hosted_space_wait(HOSTED_SPACE_OUT);
}

/*
 * The thread added a seccomp filter: the calls it may refuse never pass any more. The filter is
 * read as the thread gave it before the call and again after it; a filter that another thread
 * changed meanwhile, which the call may have taken either way, narrows every call.
 */
static void filtered(struct pass_filter *before, unsigned long user, bool all_threads)
{
	unsigned long narrowed[HOSTED_NARROWED_WORDS] = {};
	struct pass_filter *after = before ? filter_copy(user) : NULL;
	bool all = !after || after->length != before->length ||
		   memcmp(after->code, before->code, before->length * sizeof(before->code[0]));

	if (!all)
		all = hosted_host->pass_judge((const unsigned long *)before->code, before->length,
					      narrowed);
	kfree(after);
	narrow(narrowed, all, all_threads);
}

void hosted_pass_before(struct pt_regs *regs, unsigned long number)
{
	struct thread_struct *thread = &current->thread;
	unsigned long arg[6];

	if (!passes())
		return;
	thread->pass_changes = atomic_long_read(&changes);
	thread->pass_filter = NULL;
	syscall_get_arguments(current, regs, arg);
	if (number == __NR_seccomp && arg[0] == SECCOMP_SET_MODE_FILTER)
		thread->pass_filter = filter_copy(arg[2]);
	else if (number == __NR_prctl && arg[0] == PR_SET_SECCOMP &&
		 arg[1] == SECCOMP_MODE_FILTER)
		thread->pass_filter = filter_copy(arg[2]);
}

void hosted_pass_after(struct pt_regs *regs, unsigned long number)
{
	struct thread_struct *thread = &current->thread;
	struct pass_filter *filter = thread->pass_filter;
	long result = syscall_get_return_value(current, regs);
	unsigned long arg[6];

	if (!passes())
		return;
	thread->pass_filter = NULL;
	if (thread->pass_device && pass_device_again(regs, number)) {
		kfree(filter);
		return;
	}
	/* The arguments as the call had them: its result has taken the place of one on ARM64. */
	syscall_get_arguments(current, regs, arg);
	switch (number) {
	case __NR_preadv2:
	case __NR_pwritev2:
		/* No place is the file's position. */
		if (arg[3] == -1UL)
			break;
		fallthrough;
	case __NR_pread64:
	case __NR_preadv:
	case __NR_pwrite64:
	case __NR_pwritev:
		if (result >= 0)
			grant(arg[0]);
		break;
	case __NR_seccomp:
		if (arg[0] == SECCOMP_SET_MODE_STRICT && !result) {
			filtered(NULL, 0, false);
		} else if (arg[0] == SECCOMP_SET_MODE_FILTER) {
			bool sync = arg[1] & SECCOMP_FILTER_FLAG_TSYNC;
			/* With TSYNC alone, a thread's id says which thread could not take it. */
			bool done = sync && !(arg[1] & SECCOMP_FILTER_FLAG_NEW_LISTENER) ?
					    !result : result >= 0;

			if (done)
				filtered(filter, arg[2], sync);
		}
		break;
	case __NR_prctl:
		if (arg[0] == PR_SET_SECCOMP && !result)
			filtered(arg[1] == SECCOMP_MODE_FILTER ? filter : NULL, arg[2], false);
		break;
	case __NR_inotify_add_watch:
	case __NR_fanotify_mark:
		if (result >= 0)
			take_away_where(watched, 0);
		break;
	case __NR_fcntl:
		if (arg[1] == F_NOTIFY && !result)
			take_away_where(watched, 0);
		break;
	case __NR_setrlimit:
		if (arg[0] == RLIMIT_FSIZE && !result)
			limit_set(0);
		break;
	case __NR_prlimit64:
		if (arg[1] == RLIMIT_FSIZE && arg[2] && !result)
			limit_set(arg[0]);
		break;
	}
	kfree(filter);
}

/* The commands of membarrier() that register the process. */
#define REGISTERING	(MEMBARRIER_CMD_REGISTER_GLOBAL_EXPEDITED |		\
			 MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED |		\
			 MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED_SYNC_CORE |	\
			 MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED_RSEQ)

long hosted_pass_barrier(const unsigned long *arguments)
{
	unsigned long thread = current->thread.guest;
	/* The kernel takes the low half of each. */
	unsigned int command = arguments[0];
	long result = hosted_host->device_start(thread, __NR_membarrier, arguments);

	if (result >= 0) {
		/* Let go: the task waits for the thread to ask, holding no processor. */
		if (result)
			hosted_guest_away();
		result = hosted_host->device_called(thread);
	}
	/* Threads of the process may register it at once, each for its own command. */
	if (!result && command && !(command & (command - 1)) && (command & REGISTERING))
		set_bit(__ffs(command), &current->mm->context.barriers);
	return result;
}

#ifdef CONFIG_RSEQ
/*
 * Where the host lets a thread go its code runs with no processor of the kernel's, so another thread of the
 * program may run as the one that it was told: what programs keep for each processor would have two users. The
 * host's kernel knows better, but it would write to the program's memory by itself, which may be gone or shared
 * by then. So there is no such thing there, and a program does without.
 */
HOSTED_WRAPS_CALL4(rseq, struct rseq __user *, area, u32, length, int, flags, u32, signature)
{
	if (passes())
		return -ENOSYS;
	return hosted_real_rseq(area, length, flags, signature);
}
#endif

static bool in_time_namespace(void)
{
#ifdef CONFIG_TIME_NS
	return current->nsproxy && current->nsproxy->time_ns != &init_time_ns;
#else
	return false;
#endif
}

/* Each time before the thread runs its code: what it was given still holds, or it goes. */
void hosted_pass_enter(void)
{
	struct thread_struct *thread = &current->thread;
	struct hosted_passes *given;
	struct pass_record *record;
	unsigned long fd;

	if (!passes())
		return;
	/* A thread that a debugger or the audit follows: every call it makes is seen here. */
	if (!thread->pass_all && (test_thread_flag(TIF_SYSCALL_TRACE) ||
				  test_thread_flag(TIF_SYSCALL_AUDIT) ||
				  test_thread_flag(TIF_SINGLESTEP))) {
		unsigned long none[HOSTED_NARROWED_WORDS] = {};

		thread->pass_told = true;
		narrow(none, true, false);
	}
	/* Every thread of a process that went into a time namespace is in it, and comes by here. */
	if (!thread->pass_timed && in_time_namespace()) {
		thread->pass_timed = true;
		thread->pass_told = false;
	}
	/* A new host thread has none of the narrowing its filters ask for. */
	if (!thread->pass_told) {
		unsigned long ways = (thread->pass_all ? HOSTED_NARROW_ALL : 0) |
				     (thread->pass_timed ? HOSTED_NARROW_MONOTONIC : 0);

		thread->pass_told = true;
		if (ways || memchr_inv(thread->pass_narrowed, 0, sizeof(thread->pass_narrowed)))
			hosted_host->pass_narrow(thread->guest, thread->pass_narrowed, ways,
						 false);
	}
	given = READ_ONCE(current->mm->context.passes);
	if (!given)
		return;
	spin_lock(&given->lock);
	if (given->files != current->files) {
		/* Another table: the numbers are another's, and none of them holds here. */
		xa_for_each(&given->records, fd, record)
			drop(given, thread->guest, fd, record);
		given->files = current->files;
		spin_unlock(&given->lock);
		return;
	}
	rcu_read_lock();
	xa_for_each(&given->records, fd, record) {
		if (!record->rights || record->cred != current_cred() ||
		    files_lookup_fd_raw(current->files, fd) != record->file)
			drop(given, thread->guest, fd, record);
	}
	rcu_read_unlock();
	spin_unlock(&given->lock);
}

void hosted_pass_clone(struct task_struct *task, unsigned long flags)
{
	struct hosted_passes *given;

	/* The new process shares the table: it may change it where this one never looks. */
	if (!passes() || !(flags & CLONE_FILES) || (flags & CLONE_VM) || !current->mm)
		return;
	given = READ_ONCE(current->mm->context.passes);
	if (!given)
		return;
	spin_lock(&given->lock);
	{
		struct pass_record *record;
		unsigned long fd;

		xa_for_each(&given->records, fd, record)
			take_away(given, fd, record);
	}
	spin_unlock(&given->lock);
}

/*
 * The address space is gone, and with it the host's process: only what this kernel holds for
 * it goes. Also from where nothing may sleep, as the last user of an address space may be.
 */
void hosted_pass_end(struct mm_struct *mm)
{
	struct hosted_passes *given = mm->context.passes;
	struct pass_record *record;
	unsigned long fd;

	if (!given)
		return;
	mm->context.passes = NULL;
	spin_lock(&passing_lock);
	list_del(&given->all);
	spin_unlock(&passing_lock);
	xa_for_each(&given->records, fd, record)
		record_free(record);
	xa_destroy(&given->records);
	kfree(given);
}
