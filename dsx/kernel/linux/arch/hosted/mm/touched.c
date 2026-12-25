// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Which of the kernel's memory each process has the kernel touch, for a kernel that is made to
 * measure it (CONFIG_HOSTED_TOUCHED).
 *
 * A process whose compartment holds the kernel's memory pays for it in page tables, by how much of
 * it the kernel's code touches for that process and how far apart that is. This says both, for every
 * process that lives, in /proc/hosted_touched. Writing anything there begins the count again, so a
 * stretch of time can be measured by itself.
 *
 * The compiler calls a function here for every access the kernel's C code makes, as it does for the
 * kernel's own search for data races (-fsanitize=thread, see the Makefile). Such a call marks the
 * page of the access, the page of the code that made it and the page of the stack it is on. Counted
 * is what a task of a process does for that process: no interrupt, no softirq and no kernel thread.
 *
 * Not seen are accesses of assembly code, but for what memcpy, memmove and memset are given, and
 * those of programs of BPF. Code marked noinstr is left out by the compiler.
 *
 * This file is compiled without those calls. What it calls may have them, so it hides the task
 * before it does (hosted_touched_visit.hidden).
 */

#include <linux/atomic.h>
#include <linux/bitmap.h>
#include <linux/bitops.h>
#include <linux/hash.h>
#include <linux/init.h>
#include <linux/mm.h>
#include <linux/page-flags.h>
#include <linux/pid.h>
#include <linux/pid_namespace.h>
#include <linux/preempt.h>
#include <linux/proc_fs.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/signal.h>
#include <linux/sched/task.h>
#include <linux/seq_file.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/vmalloc.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/sections.h>
#include <asm/touched.h>

/* The host gives memory in pieces of 64 KiB, and one page of a page table covers 2 MiB. */
#define PIECE_PAGES	(SZ_64K / PAGE_SIZE)
#define RANGE_PAGES	(SZ_2M / PAGE_SIZE)
#define RANGES_PAGES	(SZ_1G / PAGE_SIZE)

/* What a process has had touched. Each bit is a page, and in `files` a piece of 64 KiB. */
struct hosted_touched {
	/* Of the kernel's physical memory. */
	unsigned long *memory;
	/* Of the range the kernel maps memory in, which begins with the records of its pages. */
	unsigned long *window;
	/* Of the files of the host that follow the physical memory. */
	unsigned long *files;
	atomic64_t visits;
	/* What each visit touched, added up: pages, and ranges of 2 MiB. */
	atomic64_t visit_pages;
	atomic64_t visit_ranges;
	/* Accesses of visits that touched more than there is room to tell apart. */
	atomic64_t visit_lost;
};

/* Set once the kernel has started: before, a task may have no stack to be found by. */
static bool counting __read_mostly;

static unsigned long memory_pages __read_mostly;
static unsigned long window_start __read_mostly;
static unsigned long window_pages __read_mostly;
static unsigned long file_pieces __read_mostly;

static __always_inline void mark(unsigned long *bits, unsigned long bit)
{
	/* Nearly every access is to a page that is marked: that only reads. */
	if (!(READ_ONCE(bits[BIT_WORD(bit)]) & BIT_MASK(bit)))
		__atomic_fetch_or(&bits[BIT_WORD(bit)], BIT_MASK(bit), __ATOMIC_RELAXED);
}

/*
 * Whether `number` is new in this visit. The task alone uses `seen`, and an interrupt counts nothing.
 * An entry is the number with the visit in its upper half, so a new visit empties the whole.
 */
static __always_inline bool is_new(u64 *seen, unsigned int bits, u32 visit, u32 number, bool *lost)
{
	u64 entry = (u64)visit << 32 | number;
	unsigned int at = hash_32(number, bits), i;

	for (i = 0; i < 8; i++) {
		u64 *place = &seen[(at + i) & ((1U << bits) - 1)];

		if (*place == entry)
			return false;
		if (*place >> 32 != visit) {
			*place = entry;
			return true;
		}
	}
	*lost = true;
	return false;
}

static __always_inline void touched_page(struct hosted_touched *touched,
					 struct hosted_touched_visit *visit, unsigned long address)
{
	unsigned long page = (address - hosted_memory_base) >> PAGE_SHIFT;
	bool lost = false;

	if (page < memory_pages) {
		mark(touched->memory, page);
	} else if ((page - memory_pages) / PIECE_PAGES < file_pieces) {
		mark(touched->files, (page - memory_pages) / PIECE_PAGES);
	} else {
		page = (address - window_start) >> PAGE_SHIFT;
		/* Neither: the host's own memory, or an address of the program's. */
		if (page >= window_pages)
			return;
		mark(touched->window, page);
		/* Told apart from the pages of memory within a visit. */
		page |= 1UL << 31;
	}

	if (is_new(visit->pages, ilog2(HOSTED_TOUCHED_VISIT_PAGES), visit->number, page, &lost))
		atomic64_inc(&touched->visit_pages);
	if (is_new(visit->ranges, ilog2(HOSTED_TOUCHED_VISIT_RANGES), visit->number,
		   page / RANGE_PAGES, &lost))
		atomic64_inc(&touched->visit_ranges);
	if (lost)
		atomic64_inc(&touched->visit_lost);
}

static __always_inline void touch(const volatile void *at, unsigned long size, unsigned long code)
{
	unsigned long address = (unsigned long)at, page;
	struct hosted_touched *touched;
	struct task_struct *task;
	struct mm_struct *mm;

	if (!READ_ONCE(counting))
		return;
	/* A thread of the host's that calls into the kernel is on no stack of the kernel's. */
	if ((hosted_stack_pointer - hosted_memory_base) >> PAGE_SHIFT >= memory_pages)
		return;
	task = hosted_current();
	if (!task->thread.guest || (task->flags & PF_KTHREAD) || !in_task() ||
	    task->thread.touches.hidden)
		return;
	mm = task->mm;
	if (!mm)
		return;
	touched = mm->context.touched;
	if (!touched || !size)
		return;
	for (page = address & PAGE_MASK; page <= address + size - 1; page += PAGE_SIZE)
		touched_page(touched, &task->thread.touches, page);
	touched_page(touched, &task->thread.touches, code);
	touched_page(touched, &task->thread.touches, hosted_stack_pointer);
}

#define CODE ((unsigned long)__builtin_return_address(0))

/* The functions the compiler calls. Their names and arguments are the compiler's. */

void __tsan_init(void);
void __tsan_init(void)
{
}

#define TOUCHES(kind, size)						\
	void __tsan_##kind##size(void *at);				\
	void __tsan_##kind##size(void *at)				\
	{								\
		touch(at, size, CODE);					\
	}

#define TOUCHES_OF_SIZE(size)						\
	TOUCHES(read, size)						\
	TOUCHES(write, size)						\
	TOUCHES(read_write, size)					\
	TOUCHES(volatile_read, size)					\
	TOUCHES(volatile_write, size)					\
	TOUCHES(unaligned_read, size)					\
	TOUCHES(unaligned_write, size)					\
	TOUCHES(unaligned_read_write, size)				\
	TOUCHES(unaligned_volatile_read, size)				\
	TOUCHES(unaligned_volatile_write, size)

TOUCHES_OF_SIZE(1)
TOUCHES_OF_SIZE(2)
TOUCHES_OF_SIZE(4)
TOUCHES_OF_SIZE(8)
TOUCHES_OF_SIZE(16)

void *__tsan_memcpy(void *to, const void *from, size_t size);
void *__tsan_memcpy(void *to, const void *from, size_t size)
{
	touch(to, size, CODE);
	touch(from, size, CODE);
	return memcpy(to, from, size);
}

void *__tsan_memmove(void *to, const void *from, size_t size);
void *__tsan_memmove(void *to, const void *from, size_t size)
{
	touch(to, size, CODE);
	touch(from, size, CODE);
	return memmove(to, from, size);
}

void *__tsan_memset(void *at, int value, size_t size);
void *__tsan_memset(void *at, int value, size_t size)
{
	touch(at, size, CODE);
	return memset(at, value, size);
}

/*
 * The compiler has the atomic operations done here as well. Each is as strongly ordered as there is,
 * which is never weaker than what the code asked for.
 */
#define ATOMIC_CHANGE(bits, name)						\
	u##bits __tsan_atomic##bits##_##name(volatile u##bits *at, u##bits value, int order); \
	u##bits __tsan_atomic##bits##_##name(volatile u##bits *at, u##bits value, int order)  \
	{								\
		touch(at, sizeof(*at), CODE);				\
		return __atomic_##name(at, value, __ATOMIC_SEQ_CST);	\
	}

#define ATOMIC_COMPARE(bits, name, weak)					\
	int __tsan_atomic##bits##_compare_exchange_##name(volatile u##bits *at,	\
			u##bits *old, u##bits value, int order, int failed);	\
	int __tsan_atomic##bits##_compare_exchange_##name(volatile u##bits *at,	\
			u##bits *old, u##bits value, int order, int failed)	\
	{								\
		touch(at, sizeof(*at), CODE);				\
		return __atomic_compare_exchange_n(at, old, value, weak,	\
						   __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);	\
	}

#define ATOMICS(bits)							\
	u##bits __tsan_atomic##bits##_load(const volatile u##bits *at, int order);	\
	u##bits __tsan_atomic##bits##_load(const volatile u##bits *at, int order)	\
	{								\
		touch(at, sizeof(*at), CODE);				\
		return __atomic_load_n(at, __ATOMIC_SEQ_CST);		\
	}								\
	void __tsan_atomic##bits##_store(volatile u##bits *at, u##bits value, int order); \
	void __tsan_atomic##bits##_store(volatile u##bits *at, u##bits value, int order)  \
	{								\
		touch(at, sizeof(*at), CODE);				\
		__atomic_store_n(at, value, __ATOMIC_SEQ_CST);		\
	}								\
	u##bits __tsan_atomic##bits##_exchange(volatile u##bits *at, u##bits value, int order); \
	u##bits __tsan_atomic##bits##_exchange(volatile u##bits *at, u##bits value, int order)  \
	{								\
		touch(at, sizeof(*at), CODE);				\
		return __atomic_exchange_n(at, value, __ATOMIC_SEQ_CST);	\
	}								\
	ATOMIC_CHANGE(bits, fetch_add)					\
	ATOMIC_CHANGE(bits, fetch_sub)					\
	ATOMIC_CHANGE(bits, fetch_and)					\
	ATOMIC_CHANGE(bits, fetch_or)					\
	ATOMIC_CHANGE(bits, fetch_xor)					\
	ATOMIC_CHANGE(bits, fetch_nand)					\
	ATOMIC_COMPARE(bits, strong, 0)					\
	ATOMIC_COMPARE(bits, weak, 1)					\
	u##bits __tsan_atomic##bits##_compare_exchange_val(volatile u##bits *at,	\
			u##bits old, u##bits value, int order, int failed);	\
	u##bits __tsan_atomic##bits##_compare_exchange_val(volatile u##bits *at,	\
			u##bits old, u##bits value, int order, int failed)	\
	{								\
		touch(at, sizeof(*at), CODE);				\
		__atomic_compare_exchange_n(at, &old, value, 0,		\
					    __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);	\
		return old;						\
	}

ATOMICS(8)
ATOMICS(16)
ATOMICS(32)
ATOMICS(64)

void __tsan_atomic_thread_fence(int order);
void __tsan_atomic_thread_fence(int order)
{
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
}

void __tsan_atomic_signal_fence(int order);
void __tsan_atomic_signal_fence(int order)
{
	barrier();
}

static void *bits_for(unsigned long count)
{
	return vzalloc(BITS_TO_LONGS(count) * sizeof(long));
}

static void let_go(struct hosted_touched *touched)
{
	/* The last hold on an address space may go where nothing may sleep. */
	vfree_atomic(touched->memory);
	vfree_atomic(touched->window);
	vfree_atomic(touched->files);
	kfree(touched);
}

void hosted_touched_begin(struct mm_struct *mm)
{
	struct hosted_touched *touched;
	bool hidden = current->thread.touches.hidden;

	if (!READ_ONCE(counting))
		return;
	current->thread.touches.hidden = true;
	touched = kzalloc(sizeof(*touched), GFP_KERNEL);
	if (touched) {
		touched->memory = bits_for(memory_pages);
		touched->window = bits_for(window_pages);
		/* One more, so that there is an array without files too. */
		touched->files = bits_for(file_pieces + 1);
		if (touched->memory && touched->window && touched->files)
			mm->context.touched = touched;
		else
			let_go(touched);
	}
	if (!mm->context.touched)
		pr_warn_once("hosted: no memory to count what a process touches\n");
	current->thread.touches.hidden = hidden;
}

void hosted_touched_end(struct mm_struct *mm)
{
	if (mm->context.touched)
		let_go(mm->context.touched);
	mm->context.touched = NULL;
}

void hosted_touched_visit(void)
{
	struct hosted_touched *touched = current->mm ? current->mm->context.touched : NULL;

	/* 0 is what an entry that was never written says. */
	if (!++current->thread.touches.number)
		current->thread.touches.number = 1;
	if (touched)
		atomic64_inc(&touched->visits);
}

/* What pages are used for, as far as their records say. */
enum {
	OF_CODE,	/* the kernel's code and read-only data */
	OF_START,	/* its data, and what it took as it started and never frees */
	OF_SLABS,
	OF_TABLES,	/* page tables */
	OF_PROGRAMS,	/* memory of programs, and contents of files */
	OF_REST,	/* stacks, and what drivers and others took in pages */
	USES
};

static int used_for(unsigned long pfn)
{
	unsigned long address = (unsigned long)__va(PFN_PHYS(pfn));
	struct folio *folio;
	struct page *page;

	if (address >= (unsigned long)_text && address < (unsigned long)__init_begin)
		return OF_CODE;
	/* Its block is free by now, and the records of its pages may be gone. */
	if (!pfn_to_online_page(ALIGN_DOWN(pfn, pageblock_nr_pages)))
		return OF_REST;
	page = pfn_to_page(pfn);
	if (PageReserved(page))
		return OF_START;
	/* Read as they are: a page that is freed meanwhile is counted for something else. */
	folio = page_folio(page);
	if (folio_test_slab(folio))
		return OF_SLABS;
	if (PageTable(page))
		return OF_TABLES;
	return READ_ONCE(folio->mapping) ? OF_PROGRAMS : OF_REST;
}

/* How many groups of `each` bits, counted from the first bit, have a bit set. */
static unsigned long groups(const unsigned long *bits, unsigned long count, unsigned long each)
{
	unsigned long found = 0, at = 0;

	while ((at = find_next_bit(bits, count, at)) < count) {
		found++;
		at = (at / each + 1) * each;
	}
	return found;
}

/* The bytes of the records of pages, at the start of the window. */
static unsigned long records_pages(void)
{
	return PFN_DOWN(VMALLOC_START - window_start);
}

/* What the report works with. */
struct work {
	/* The pages of physical memory of one process, those behind the window among them. */
	unsigned long *pages;
	/* How many processes touched each page. */
	u16 *processes;
	unsigned int counted;
};

/* Adds the pages of physical memory that the kernel has mapped where the process touched them. */
static void add_mapped(const struct hosted_touched *touched, unsigned long *pages)
{
	unsigned long at = records_pages();

	for (; (at = find_next_bit(touched->window, window_pages, at)) < window_pages; at++) {
		struct page *page = vmalloc_to_page((void *)(window_start + (at << PAGE_SHIFT)));
		unsigned long pfn = page ? page_to_pfn(page) : memory_pages;

		if (pfn < memory_pages)
			__set_bit(pfn, pages);
	}
}

static void show_process(struct seq_file *to, struct task_struct *task, struct work *work)
{
	unsigned long uses[USES] = {}, ranges, wide, at;
	struct mm_struct *mm = get_task_mm(task);
	struct hosted_touched *touched;
	u64 visits;

	if (!mm)
		return;
	touched = mm->context.touched;
	if (!touched)
		goto out;
	bitmap_copy(work->pages, touched->memory, memory_pages);
	add_mapped(touched, work->pages);
	for_each_set_bit(at, work->pages, memory_pages) {
		uses[used_for(at)]++;
		if (work->processes[at] < U16_MAX)
			work->processes[at]++;
	}
	work->counted++;

	/* What tables would be needed for: all three, each by itself, as they are far apart. */
	ranges = groups(work->pages, memory_pages, RANGE_PAGES) +
		 groups(touched->window, records_pages(), RANGE_PAGES) +
		 groups(touched->files, file_pieces, RANGE_PAGES / PIECE_PAGES);
	wide = groups(work->pages, memory_pages, RANGES_PAGES) +
	       groups(touched->window, records_pages(), RANGES_PAGES) +
	       groups(touched->files, file_pieces, RANGES_PAGES / PIECE_PAGES);
	visits = atomic64_read(&touched->visits);
	seq_printf(to, "%d %s %llu %llu %llu %lld %u %lu %lu %u %lu %u %lu %lu %lu",
		   task_tgid_nr(task), task->comm, visits,
		   visits ? div64_u64(atomic64_read(&touched->visit_pages), visits) : 0,
		   visits ? div64_u64(atomic64_read(&touched->visit_ranges), visits) : 0,
		   atomic64_read(&touched->visit_lost),
		   bitmap_weight(work->pages, memory_pages),
		   groups(work->pages, memory_pages, PIECE_PAGES),
		   groups(work->pages, memory_pages, RANGE_PAGES),
		   bitmap_weight(touched->window, records_pages()),
		   groups(touched->window, records_pages(), RANGE_PAGES),
		   bitmap_weight(touched->files, file_pieces),
		   groups(touched->files, file_pieces, RANGE_PAGES / PIECE_PAGES),
		   ranges, (ranges + wide) * (PAGE_SIZE / SZ_1K));
	for (at = 0; at < USES; at++)
		seq_printf(to, " %lu", uses[at]);
	seq_putc(to, '\n');
out:
	mmput(mm);
}

/* The next process whose number is `*number` or more, held; NULL after the last. */
static struct task_struct *next_process(int *number)
{
	struct task_struct *task = NULL;
	struct pid *pid;

	rcu_read_lock();
	while (!task && (pid = find_ge_pid(*number, &init_pid_ns))) {
		*number = pid_nr(pid) + 1;
		task = pid_task(pid, PIDTYPE_TGID);
	}
	if (task)
		get_task_struct(task);
	rcu_read_unlock();
	return task;
}

/*
 * The pages at least `least` processes touched: how many, in how many ranges of 2 MiB they are, and in
 * how many they would be side by side.
 */
static void show_shared(struct seq_file *to, struct work *work, unsigned int least)
{
	unsigned long at, uses[USES] = {}, pages = 0;

	bitmap_zero(work->pages, memory_pages);
	for (at = 0; at < memory_pages; at++) {
		if (work->processes[at] < least)
			continue;
		__set_bit(at, work->pages);
		uses[used_for(at)]++;
		pages++;
	}
	seq_printf(to, "# touched by %u or more: %lu pages in %lu ranges, side by side %lu;", least,
		   pages, groups(work->pages, memory_pages, RANGE_PAGES),
		   DIV_ROUND_UP(pages, RANGE_PAGES));
	for (at = 0; at < USES; at++)
		seq_printf(to, " %lu", uses[at]);
	seq_putc(to, '\n');
}

static int show(struct seq_file *to, void *unused)
{
	struct task_struct *task;
	struct work work = {};
	int number = 1, error = -ENOMEM;

	current->thread.touches.hidden = true;
	work.pages = bits_for(memory_pages);
	work.processes = vcalloc(memory_pages, sizeof(*work.processes));
	if (!work.pages || !work.processes)
		goto out;
	seq_puts(to, "# pid name visits | a visit: pages ranges lost | memory: pages pieces ranges |"
		     " records: pages ranges | files: pieces ranges | all: ranges tables_KiB |"
		     " pages of: code start slabs tables programs rest\n"
		     "# a piece is 64 KiB, a range 2 MiB; tables_KiB is computed, for one set of page"
		     " tables with a page for each range and each GiB\n");
	while ((task = next_process(&number))) {
		show_process(to, task, &work);
		put_task_struct(task);
		cond_resched();
	}
	show_shared(to, &work, 1);
	show_shared(to, &work, max(2U, work.counted / 2));
	show_shared(to, &work, max(2U, work.counted));
	error = 0;
out:
	vfree(work.pages);
	vfree(work.processes);
	current->thread.touches.hidden = false;
	return error;
}

static int open(struct inode *inode, struct file *file)
{
	/* A line for each process, for more of them than a guest has. */
	return single_open_size(file, show, NULL, SZ_128K);
}

/* Begins again. What a task touches at this moment may be of before or after. */
static ssize_t again(struct file *file, const char __user *from, size_t length, loff_t *at)
{
	struct task_struct *task;
	int number = 1;

	current->thread.touches.hidden = true;
	while ((task = next_process(&number))) {
		struct mm_struct *mm = get_task_mm(task);
		struct hosted_touched *touched = mm ? mm->context.touched : NULL;

		if (touched) {
			bitmap_zero(touched->memory, memory_pages);
			bitmap_zero(touched->window, window_pages);
			bitmap_zero(touched->files, file_pieces);
			atomic64_set(&touched->visits, 0);
			atomic64_set(&touched->visit_pages, 0);
			atomic64_set(&touched->visit_ranges, 0);
			atomic64_set(&touched->visit_lost, 0);
		}
		if (mm)
			mmput(mm);
		put_task_struct(task);
		cond_resched();
	}
	current->thread.touches.hidden = false;
	return length;
}

static const struct proc_ops touched_ops = {
	.proc_open	= open,
	.proc_read	= seq_read,
	.proc_write	= again,
	.proc_lseek	= seq_lseek,
	.proc_release	= single_release,
};

/* Before the first program runs, so every process is counted. */
static int __init touched_init(void)
{
	if (!proc_create("hosted_touched", 0600, NULL, &touched_ops))
		return -ENOMEM;
	memory_pages = PFN_DOWN(hosted_host->memory_size);
	window_start = hosted_vmemmap_start;
	window_pages = PFN_DOWN(VMALLOC_END - window_start);
	file_pieces = hosted_host->file_room / SZ_64K;
	WRITE_ONCE(counting, true);
	return 0;
}
late_initcall(touched_init);
