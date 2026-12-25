// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * process_vm_readv and process_vm_writev: another process's memory, read or written where it is.
 *
 * The kernel's own way (mm/process_vm_access.c) pins the pages of the other process, which brings
 * each that is a process's own into the kernel's memory, and has it go home when the pin ends, or
 * stay for good when processes share it (own.c). Who reads a crashed process does that for
 * thousands of pages. Here the bytes of a page that is there are copied where they are, by the host in
 * the process's memory and by the kernel in its own (hosted_remote_bytes()), by way of a buffer of a
 * page at most that lives as long as the call. Every other page goes the kernel's way, one at a time:
 * one that is not there yet, one that a write has to copy first, and code that is written.
 *
 * All else is as the kernel's own calls have it: who may, the order of the checks, how much is done
 * before a part that cannot be read or written, and what the call says then.
 */

#include <linux/compat.h>
#include <linux/err.h>
#include <linux/minmax.h>
#include <linux/mm.h>
#include <linux/mmap_lock.h>
#include <linux/ptrace.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/slab.h>
#include <linux/syscalls.h>
#include <linux/uio.h>
#include <trace/hooks/mm.h>

#include <asm/host.h>
#include <asm/own.h>

long __real_sys_process_vm_readv(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				 const struct iovec __user *rvec, unsigned long riovcnt,
				 unsigned long flags);
long __real_sys_process_vm_writev(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				  const struct iovec __user *rvec, unsigned long riovcnt,
				  unsigned long flags);
long __wrap_sys_process_vm_readv(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				 const struct iovec __user *rvec, unsigned long riovcnt,
				 unsigned long flags);
long __wrap_sys_process_vm_writev(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				  const struct iovec __user *rvec, unsigned long riovcnt,
				  unsigned long flags);

/*
 * Does `length` bytes in one page by the kernel's own way. Nothing is taken from `iter` when the
 * page cannot be had.
 */
static int by_pin(struct mm_struct *mm, unsigned long address, size_t length,
		  struct iov_iter *iter, bool write)
{
	struct page *page;
	int locked = 1;
	size_t copied;
	long pinned;

	mmap_read_lock(mm);
	pinned = pin_user_pages_remote(mm, address & PAGE_MASK, 1, write ? FOLL_WRITE : 0, &page,
				       &locked);
	if (locked)
		mmap_read_unlock(mm);
	if (pinned <= 0)
		return -EFAULT;
	if (write)
		copied = copy_page_from_iter(page, offset_in_page(address), length, iter);
	else
		copied = copy_page_to_iter(page, offset_in_page(address), length, iter);
	unpin_user_pages_dirty_lock(&page, 1, write);
	return copied < length ? -EFAULT : 0;
}

/* Does `length` bytes in one page of the process. `bytes` has room for them. */
static int one_part(struct mm_struct *mm, unsigned long address, size_t length,
		    struct iov_iter *iter, void *bytes, bool write)
{
	size_t copied;

	if (!write) {
		if (!hosted_remote_bytes(mm, address, bytes, length, 0))
			return by_pin(mm, address, length, iter, write);
		return copy_to_iter(bytes, length, iter) < length ? -EFAULT : 0;
	}
	copied = copy_from_iter(bytes, length, iter);
	if (!copied)
		return -EFAULT;
	if (!hosted_remote_bytes(mm, address, bytes, copied, FOLL_WRITE)) {
		iov_iter_revert(iter, copied);
		return by_pin(mm, address, length, iter, write);
	}
	return copied < length ? -EFAULT : 0;
}

static ssize_t every_part(struct mm_struct *mm, struct iov_iter *iter, const struct iovec *remote,
			  unsigned long count, void *bytes, bool write)
{
	size_t total = iov_iter_count(iter);
	unsigned long at;
	int error = 0;

	for (at = 0; at < count && !error; at++) {
		unsigned long address = (unsigned long)remote[at].iov_base;
		size_t left = remote[at].iov_len;

		while (left && iov_iter_count(iter) && !error) {
			size_t now = min3(left, iov_iter_count(iter),
					  (size_t)(PAGE_SIZE - offset_in_page(address)));

			if (fatal_signal_pending(current)) {
				error = -EFAULT;
				break;
			}
			cond_resched();
			error = one_part(mm, address, now, iter, bytes, write);
			address += now;
			left -= now;
		}
	}
	total -= iov_iter_count(iter);
	return total ? total : error;
}

static ssize_t with_process(pid_t pid, struct iov_iter *iter, const struct iovec *remote,
			    unsigned long count, bool write)
{
	struct task_struct *task;
	struct mm_struct *mm;
	unsigned long at = 0;
	ssize_t refused = 0;
	ssize_t done;
	void *bytes;

	while (at < count && !remote[at].iov_len)
		at++;
	if (at == count)
		return 0;
	bytes = kmalloc(min_t(size_t, iov_iter_count(iter), PAGE_SIZE), GFP_KERNEL);
	if (!bytes)
		return -ENOMEM;
	task = find_get_task_by_vpid(pid);
	if (!task) {
		done = -ESRCH;
		goto free;
	}
	mm = mm_access(task, PTRACE_MODE_ATTACH_REALCREDS);
	if (IS_ERR(mm)) {
		done = PTR_ERR(mm) == -EACCES ? -EPERM : PTR_ERR(mm);
		goto put;
	}
	trace_android_rvh_process_vm_rw_core(task, write, &refused);
	done = refused ? refused : every_part(mm, iter, remote, count, bytes, write);
	mmput(mm);
put:
	put_task_struct(task);
free:
	kfree(bytes);
	return done;
}

static ssize_t other_memory(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
			    const struct iovec __user *rvec, unsigned long riovcnt, bool write)
{
	struct iovec local_stack[UIO_FASTIOV], remote_stack[UIO_FASTIOV];
	struct iovec *local = local_stack, *remote;
	struct iov_iter iter;
	ssize_t done;

	done = import_iovec(write ? ITER_SOURCE : ITER_DEST, lvec, liovcnt, UIO_FASTIOV, &local,
			    &iter);
	if (done < 0)
		return done;
	done = 0;
	if (!iov_iter_count(&iter))
		goto free;
	remote = iovec_from_user(rvec, riovcnt, UIO_FASTIOV, remote_stack, in_compat_syscall());
	if (IS_ERR(remote)) {
		done = PTR_ERR(remote);
		goto free;
	}
	done = with_process(pid, &iter, remote, riovcnt, write);
	if (remote != remote_stack)
		kfree(remote);
free:
	kfree(local);
	return done;
}

long __wrap_sys_process_vm_readv(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				 const struct iovec __user *rvec, unsigned long riovcnt,
				 unsigned long flags)
{
	if (!hosted_host->page_owners || flags)
		return __real_sys_process_vm_readv(pid, lvec, liovcnt, rvec, riovcnt, flags);
	return other_memory(pid, lvec, liovcnt, rvec, riovcnt, false);
}

long __wrap_sys_process_vm_writev(pid_t pid, const struct iovec __user *lvec, unsigned long liovcnt,
				  const struct iovec __user *rvec, unsigned long riovcnt,
				  unsigned long flags)
{
	if (!hosted_host->page_owners || flags)
		return __real_sys_process_vm_writev(pid, lvec, liovcnt, rvec, riovcnt, flags);
	return other_memory(pid, lvec, liovcnt, rvec, riovcnt, true);
}
