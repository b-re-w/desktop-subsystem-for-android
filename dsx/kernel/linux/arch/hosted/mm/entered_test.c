// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_the_host_is_told_of_a_page_once_the_lock_of_its_table_is_free
 *
 * A fault enters a page in the tables with their lock held, and the host is told of it after that lock
 * is free (hosted_space_mapped()). Between the two somebody may take the page away again, or put another
 * there: the host never hears of the one that went, and has in the end what the tables say.
 */

#include <linux/completion.h>
#include <linux/fcntl.h>
#include <linux/fdtable.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/pgtable.h>
#include <linux/sched/mm.h>
#include <linux/spinlock.h>
#include <linux/syscalls.h>
#include <linux/uaccess.h>
#include <linux/userfaultfd.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/syscall.h>
#include <asm/tlbflush.h>
#include <asm/unistd.h>

#define AT	(1UL << 32)
#define PAGES	16UL
/* Where the test has what its calls copy from, and behind that what they are given to read. */
#define SOURCE	(AT + SZ_1G)
#define ROUNDS	400
#define NOTHING	ULONG_MAX

/*
 * What the host was told of last for each page of the test's, and by whom it is really told. None of it
 * goes with the code that only runs as the kernel starts: another processor may still be in a call of
 * this table when the test puts the real one back.
 */
static struct hosted_host heard;
static const struct hosted_host *real;
static unsigned long space;
static unsigned long knows[PAGES];
static DEFINE_SPINLOCK(knowing);
/* The lock of the table those pages are in, and how often the host was told while the teller had it. */
static spinlock_t *table_lock;
static bool alone;
static unsigned int told, locked;
/* While a call fills the test's pages: how often the host was told before the last one was there. */
static bool together;
static unsigned int early;

static void note(unsigned long guest, unsigned long pages, unsigned long at)
{
	unsigned long end = min(guest + (pages << PAGE_SHIFT), AT + PAGES * PAGE_SIZE);
	unsigned long page = max(guest, AT), flags;

	spin_lock_irqsave(&knowing, flags);
	for (; page < end; page += PAGE_SIZE)
		knows[(page - AT) >> PAGE_SHIFT] = at == NOTHING ? NOTHING : at + (page - guest);
	spin_unlock_irqrestore(&knowing, flags);
}

static pmd_t *table_at(struct mm_struct *mm, unsigned long at)
{
	return pmd_offset(pud_offset(p4d_offset(pgd_offset(mm, at), at), at), at);
}

/* Where the page is that the tables have at `at`, NOTHING when they have none. */
static unsigned long entered(struct mm_struct *mm, unsigned long at)
{
	pmd_t *table = table_at(mm, at);
	unsigned long where = NOTHING;
	pte_t *pte;

	if (pmd_leaf(pmdp_get(table)))
		return (pmd_pfn(pmdp_get(table)) << PAGE_SHIFT) + (at & ~PMD_MASK);
	pte = pte_offset_map(table, at);
	if (pte) {
		if (pte_present(ptep_get(pte)))
			where = pte_pfn(ptep_get(pte)) << PAGE_SHIFT;
		pte_unmap(pte);
	}
	return where;
}

static void hear_map(unsigned long whose, unsigned long guest, unsigned long pages,
		     unsigned long at, unsigned int access)
{
	if (whose == space && guest < AT + PAGES * PAGE_SIZE && guest + pages * PAGE_SIZE > AT) {
		told++;
		if (alone && table_lock && spin_is_locked(table_lock))
			locked++;
		if (together && entered(current->mm, AT + (PAGES - 1) * PAGE_SIZE) == NOTHING)
			early++;
		note(guest, pages, at);
	}
	real->space_map(whose, guest, pages, at, access);
}

static void hear_unmap(unsigned long whose, unsigned long guest, unsigned long pages)
{
	if (whose == space)
		note(guest, pages, NOTHING);
	real->space_unmap(whose, guest, pages);
}

/* Has the fault of a write at `at` enter its page, and leaves the host to be told in `mapped`. */
static bool __init enter(struct mm_struct *mm, unsigned long at, struct hosted_mapped *mapped)
{
	vm_fault_t fault;

	current->thread.mapped = mapped;
	fault = handle_mm_fault(vma_lookup(mm, at), at, FAULT_FLAG_WRITE, NULL);
	current->thread.mapped = NULL;
	return !(fault & (VM_FAULT_ERROR | VM_FAULT_RETRY | VM_FAULT_COMPLETED));
}

static const char *__init in_between(struct mm_struct *mm)
{
	struct hosted_mapped first = { .start = ULONG_MAX }, second = { .start = ULONG_MAX };
	const unsigned long at = AT + 2 * PAGE_SIZE;
	const char *wrong = NULL;
	unsigned int before = told;
	unsigned long page;

	mmap_read_lock(mm);
	if (!enter(mm, at, &first))
		wrong = "no page was entered";
	else if (told != before)
		wrong = "the host was told before the fault was over";
	if (wrong)
		goto out;
	/* The page goes, as with MADV_DONTNEED or when memory is short. */
	zap_page_range_single(vma_lookup(mm, at), at, PAGE_SIZE, NULL);
	hosted_space_mapped(mm, &first);
	if (told != before || knows[2] != NOTHING) {
		wrong = "the host was told of a page that went";
		goto out;
	}
	/* And now another one comes there before the first fault tells. */
	if (!enter(mm, at, &first))
		wrong = "no page was entered again";
	if (wrong)
		goto out;
	page = entered(mm, at);
	zap_page_range_single(vma_lookup(mm, at), at, PAGE_SIZE, NULL);
	if (!enter(mm, at, &second)) {
		wrong = "no page was entered in place of one that went";
		goto out;
	}
	hosted_space_mapped(mm, &first);
	if (page == NOTHING || knows[2] != entered(mm, at))
		wrong = "the host does not have the page that came in place of one that went";
	hosted_space_mapped(mm, &second);
	if (!wrong && knows[2] != entered(mm, at))
		wrong = "the host has something else after the second fault told";
out:
	mmap_read_unlock(mm);
	return wrong;
}

struct toucher {
	struct mm_struct *mm;
	struct completion go, done;
	bool over;
	int error;
};

static int __init touches(void *with)
{
	struct toucher *it = with;

	kthread_use_mm(it->mm);
	for (;;) {
		unsigned long page;

		wait_for_completion(&it->go);
		if (it->over)
			break;
		for (page = 0; page < PAGES; page++)
			it->error = hosted_user_fault(AT + page * PAGE_SIZE, HOSTED_ACCESS_WRITE,
						      false) ?: it->error;
		complete(&it->done);
	}
	kthread_unuse_mm(it->mm);
	complete(&it->done);
	return 0;
}

/* One thread touches the pages while this one takes them away, both as fast as they can. */
static const char *__init at_once(struct mm_struct *mm)
{
	struct toucher it = { .mm = mm };
	const char *wrong = NULL;
	struct task_struct *task;
	unsigned int round;

	init_completion(&it.go);
	init_completion(&it.done);
	task = kthread_run(touches, &it, "hosted-toucher");
	if (IS_ERR(task))
		return "no second thread";
	for (round = 0; round < ROUNDS && !wrong; round++) {
		unsigned long page;

		complete(&it.go);
		for (page = PAGES; page--;) {
			mmap_read_lock(mm);
			zap_page_range_single(vma_lookup(mm, AT), AT + page * PAGE_SIZE, PAGE_SIZE,
					      NULL);
			mmap_read_unlock(mm);
		}
		wait_for_completion(&it.done);
		mmap_read_lock(mm);
		for (page = 0; page < PAGES; page++) {
			/* It may have less than the tables, and then hears of it at the next touch. */
			if (knows[page] != NOTHING &&
			    knows[page] != entered(mm, AT + page * PAGE_SIZE))
				wrong = "the host has a page that the tables do not";
		}
		mmap_read_unlock(mm);
	}
	if (it.error)
		wrong = "a page could not be touched while others went";
	it.over = true;
	complete(&it.go);
	wait_for_completion(&it.done);
	return wrong;
}

/*
 * nfr1_the_pages_a_call_asks_for_come_to_the_host_together
 *
 * Each call asks for all pages of new memory. The host is told of them in few calls, and has them all.
 */
static const char *__init asked_for(struct mm_struct *mm)
{
	static const struct {
		long number;
		unsigned long arguments[6];
		const char *wrong;
	} calls[] __initconst = {
		{ __NR_mmap,
		  { AT, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED | MAP_POPULATE, -1UL, 0 },
		  "MAP_POPULATE did not bring its pages together" },
		{ __NR_madvise, { AT, PAGES * PAGE_SIZE, MADV_POPULATE_WRITE },
		  "MADV_POPULATE_WRITE did not bring its pages together" },
		{ __NR_mlock, { AT, PAGES * PAGE_SIZE },
		  "mlock did not bring its pages together" },
	};
	unsigned int at;

	for (at = 0; at < ARRAY_SIZE(calls); at++) {
		unsigned long page;
		long result;

		if (vm_munmap(AT, PAGES * PAGE_SIZE))
			return "the pages could not be unmapped";
		if (calls[at].number != __NR_mmap &&
		    vm_mmap(NULL, AT, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE,
			    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT)
			return "no memory was mapped once more";
		told = early = 0;
		together = true;
		result = hosted_call_for_range(calls[at].number, calls[at].arguments);
		together = false;
		if (result != (calls[at].number == __NR_mmap ? AT : 0))
			return "a call for pages failed";
		/* Pages that lie apart in the kernel's memory take a call each. */
		if (!told || told > PAGES / 2 || early)
			return calls[at].wrong;
		for (page = 0; page < PAGES; page++)
			if (knows[page] == NOTHING ||
			    knows[page] != entered(mm, AT + page * PAGE_SIZE))
				return "the host lacks a page that a call asked for";
	}
	return NULL;
}

/* What a userfaultfd's call is given to read, all of which begin with the range that is meant. */
union said {
	struct uffdio_api api;
	struct uffdio_register range;
	struct uffdio_copy copy;
	struct uffdio_zeropage zero;
};

static long __init ask(int file, unsigned int command, union said *said, size_t bytes)
{
	const unsigned long at = SOURCE + PAGES * PAGE_SIZE;
	const unsigned long arguments[6] = { file, command, at };
	long result;

	if (copy_to_user((void __user *)at, said, bytes))
		return -EFAULT;
	result = hosted_call_for_range(__NR_ioctl, arguments);
	if (copy_from_user(said, (void __user *)at, bytes))
		return -EFAULT;
	return result;
}

/* The pages are the program's now, and hold `first` and what follows it, or zeros when that is 0. */
static bool __init filled_with(struct mm_struct *mm, unsigned long first)
{
	unsigned long page, holds;

	for (page = 0; page < PAGES; page++) {
		const unsigned long at = AT + page * PAGE_SIZE;

		if (knows[page] == NOTHING || knows[page] != entered(mm, at) ||
		    get_user(holds, (unsigned long __user *)at) ||
		    holds != (first ? first + page : 0))
			return false;
	}
	return true;
}

/*
 * nfr1_what_a_userfaultfd_is_given_comes_to_the_host_together
 *
 * The pages are copied one by one and may lie anywhere, so each may take a call to the host. What counts
 * is that the first of those calls comes when the last page is there.
 */
static const char *__init filled(struct mm_struct *mm, int file)
{
	const struct uffdio_range pages = { .start = AT, .len = PAGES * PAGE_SIZE };
	union said said = { .api = { .api = UFFD_API } };
	unsigned long page;
	long result;

	/* What was there is locked, and pages of that cannot be given back. */
	if (vm_mmap(NULL, AT, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT ||
	    vm_mmap(NULL, SOURCE, (PAGES + 1) * PAGE_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != SOURCE)
		return "no memory to fill, or none to copy from";
	for (page = 0; page < PAGES; page++)
		if (put_user(page + 1, (unsigned long __user *)(SOURCE + page * PAGE_SIZE)))
			return "what is copied could not be written";
	if (ask(file, UFFDIO_API, &said, sizeof(said.api)))
		return "the userfaultfd has another interface";
	said.range = (struct uffdio_register){ .range = pages, .mode = UFFDIO_REGISTER_MODE_MISSING };
	if (ask(file, UFFDIO_REGISTER, &said, sizeof(said.range)))
		return "the userfaultfd did not take the pages";

	said.zero = (struct uffdio_zeropage){ .range = pages };
	told = early = 0;
	together = true;
	result = ask(file, UFFDIO_ZEROPAGE, &said, sizeof(said.zero));
	together = false;
	if (result || said.zero.zeropage != PAGES * PAGE_SIZE)
		return "UFFDIO_ZEROPAGE failed";
	if (!told || early)
		return "the host was told of UFFDIO_ZEROPAGE's pages before the last was there";
	if (!filled_with(mm, 0))
		return "the host lacks a page of UFFDIO_ZEROPAGE's, or it is not zeros";

	if (do_madvise(mm, AT, PAGES * PAGE_SIZE, MADV_DONTNEED))
		return "pages of zeros could not be given back";
	said.copy = (struct uffdio_copy){ .dst = AT, .src = SOURCE, .len = PAGES * PAGE_SIZE };
	told = early = 0;
	together = true;
	result = ask(file, UFFDIO_COPY, &said, sizeof(said.copy));
	together = false;
	if (result || said.copy.copy != PAGES * PAGE_SIZE)
		return "UFFDIO_COPY failed";
	if (!told || early)
		return "the host was told of UFFDIO_COPY's pages before the last was there";
	if (!filled_with(mm, 1))
		return "the host lacks a page of UFFDIO_COPY's, or it holds something else";
	return NULL;
}

static const char *__init given(struct mm_struct *mm)
{
	const char *wrong;
	long file;

	if (!IS_ENABLED(CONFIG_USERFAULTFD))
		return NULL;
	file = hosted_syscalls[__NR_userfaultfd](O_CLOEXEC, 0, 0, 0, 0, 0);
	if (file < 0)
		return "no userfaultfd";
	wrong = filled(mm, file);
	/* With them goes what the userfaultfd has to do with this address space. */
	if (vm_munmap(AT, PAGES * PAGE_SIZE) || vm_munmap(SOURCE, (PAGES + 1) * PAGE_SIZE))
		wrong = wrong ?: "what a userfaultfd filled could not be unmapped";
	close_fd(file);
	return wrong;
}

#ifdef CONFIG_TRANSPARENT_HUGEPAGE
/*
 * nfr1_the_host_is_told_of_a_huge_page_once_the_lock_of_its_table_is_free
 *
 * One entry stands for all pages of a huge one, and its lock is that of the table the entry is in. The
 * page behind it is there first, so that this table is.
 */
static const char *__init huge(struct mm_struct *mm)
{
	const unsigned long length = PMD_SIZE + PAGE_SIZE;
	const char *wrong = NULL;
	unsigned long page;
	bool had;

	if (vm_mmap(NULL, AT, length, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT)
		return "no memory was mapped for a huge page";
	if (hosted_user_fault(AT + PMD_SIZE, HOSTED_ACCESS_WRITE, false))
		return "the page behind a huge one could not be touched";
	/* The kernel gives none to anybody by itself (CONFIG_TRANSPARENT_HUGEPAGE_NEVER). */
	had = test_and_set_bit(TRANSPARENT_HUGEPAGE_REQ_MADV_FLAG, &transparent_hugepage_flags);
	if (do_madvise(mm, AT, length, MADV_HUGEPAGE))
		wrong = "huge pages could not be turned on";
	table_lock = pmd_lockptr(mm, table_at(mm, AT));
	told = locked = 0;
	alone = true;
	if (!wrong && hosted_user_fault(AT + PAGE_SIZE, HOSTED_ACCESS_WRITE, false))
		wrong = "a huge page could not be touched";
	alone = false;
	if (!had)
		clear_bit(TRANSPARENT_HUGEPAGE_REQ_MADV_FLAG, &transparent_hugepage_flags);
	if (wrong)
		return wrong;
	if (!pmd_trans_huge(pmdp_get(table_at(mm, AT))))
		return "the touch brought no huge page";
	if (locked)
		return "the host was told of a huge page with the lock of its table held";
	for (page = 0; page < PAGES; page++)
		if (knows[page] == NOTHING || knows[page] != entered(mm, AT + page * PAGE_SIZE))
			return "the host lacks a part of a huge page";
	if (vm_munmap(AT, length))
		return "a huge page could not be unmapped";
	for (page = 0; page < PAGES; page++)
		if (knows[page] != NOTHING)
			return "the host has a part of a huge page that went";
	return NULL;
}
#else
static const char *__init huge(struct mm_struct *mm)
{
	return NULL;
}
#endif

/*
 * nfr1_who_may_not_wait_reads_a_page_whose_table_is_locked
 *
 * As a futex does with the lock of its bucket: whoever reads the page beside it has the lock of the table
 * for as long as the host takes. A read that failed for that was done again and again by all who wait.
 */
static const char *__init reads_beside(struct mm_struct *mm)
{
	const unsigned int written = 0x5ec4e7da;
	unsigned int __user *word = (unsigned int __user *)(AT + 8);
	unsigned int found = 0;
	unsigned long left;
	spinlock_t *lock;

	if (vm_mmap(NULL, AT, PAGE_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT ||
	    put_user(written, word))
		return "no word to read";
	lock = pte_lockptr(mm, table_at(mm, AT));
	spin_lock(lock);
	pagefault_disable();
	left = __get_user(found, word);
	pagefault_enable();
	spin_unlock(lock);
	if (vm_munmap(AT, PAGE_SIZE))
		return "the word could not be unmapped";
	if (left)
		return "a word could not be read while the lock of its table was taken";
	return found == written ? NULL : "a read beside the lock of a table found something else";
}

static const char *__init tells(struct mm_struct *mm)
{
	unsigned long page;
	const char *wrong;

	if (vm_mmap(NULL, AT, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, 0) != AT)
		return "no memory was mapped";
	/* Small pages: a huge one has one entry for them all. */
	if (IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE) &&
	    do_madvise(mm, AT, PAGES * PAGE_SIZE, MADV_NOHUGEPAGE))
		return "huge pages could not be turned off";
	/* The first one makes the table. */
	if (hosted_user_fault(AT, HOSTED_ACCESS_WRITE, false))
		return "a page could not be touched";
	table_lock = pte_lockptr(mm, table_at(mm, AT));
	alone = true;
	told = 0;
	if (hosted_user_fault(AT + PAGE_SIZE, HOSTED_ACCESS_WRITE, false))
		return "a second page could not be touched";
	alone = false;
	if (!told || knows[1] != entered(mm, AT + PAGE_SIZE))
		return "the host was not told of a page that was touched";
	if (locked)
		return "the host was told with the lock of the table held";
	wrong = in_between(mm) ?: at_once(mm);
	if (wrong)
		return wrong;
	for (page = 0; page < PAGES; page++) {
		if (hosted_user_fault(AT + page * PAGE_SIZE, HOSTED_ACCESS_WRITE, false) ||
		    knows[page] == NOTHING || knows[page] != entered(mm, AT + page * PAGE_SIZE))
			return "a touch does not give the host what the tables have";
	}
	return asked_for(mm) ?: given(mm) ?: huge(mm) ?: reads_beside(mm);
}

static int __init entered_test(void)
{
	struct mm_struct *mm = mm_alloc();
	const char *wrong = "no address space";
	unsigned long page;

	if (mm) {
		for (page = 0; page < PAGES; page++)
			knows[page] = NOTHING;
		real = hosted_host;
		heard = *real;
		heard.space_map = hear_map;
		heard.space_unmap = hear_unmap;
		space = mm->context.space;
		/* A program's start sets it, and a userfaultfd goes by it. */
		mm->task_size = TASK_SIZE;
		smp_store_release(&hosted_host, &heard);
		kthread_use_mm(mm);
		wrong = space ? tells(mm) : "the address space has none on the host";
		kthread_unuse_mm(mm);
		mmput(mm);
		smp_store_release(&hosted_host, real);
	}
	pr_info("hosted_entered: %s: %s\n", wrong ? "FAILED" : "PASSED",
		wrong ?: "the host is told once the table is free, and of no page that went");
	return 0;
}
late_initcall_sync(entered_test);
