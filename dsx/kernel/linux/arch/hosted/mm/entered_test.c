// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr1_the_host_is_told_of_a_page_once_the_lock_of_its_table_is_free
 *
 * A fault enters a page in the tables with their lock held, and the host is told of it after that lock
 * is free (hosted_space_mapped()). Between the two somebody may take the page away again, or put another
 * there: the host never hears of the one that went, and has in the end what the tables say.
 */

#include <linux/completion.h>
#include <linux/init.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/pgtable.h>
#include <linux/sched/mm.h>
#include <linux/spinlock.h>
#include <linux/syscalls.h>

#include <asm/host.h>
#include <asm/processor.h>
#include <asm/syscall.h>
#include <asm/tlbflush.h>
#include <asm/unistd.h>

#define AT	(1UL << 32)
#define PAGES	16UL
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

static void note(unsigned long guest, unsigned long pages, unsigned long at)
{
	unsigned long end = min(guest + (pages << PAGE_SHIFT), AT + PAGES * PAGE_SIZE);
	unsigned long page = max(guest, AT), flags;

	spin_lock_irqsave(&knowing, flags);
	for (; page < end; page += PAGE_SIZE)
		knows[(page - AT) >> PAGE_SHIFT] = at == NOTHING ? NOTHING : at + (page - guest);
	spin_unlock_irqrestore(&knowing, flags);
}

static void hear_map(unsigned long whose, unsigned long guest, unsigned long pages,
		     unsigned long at, unsigned int access)
{
	if (whose == space && guest < AT + PAGES * PAGE_SIZE && guest + pages * PAGE_SIZE > AT) {
		told++;
		if (alone && table_lock && spin_is_locked(table_lock))
			locked++;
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

static pmd_t *__init table_at(struct mm_struct *mm, unsigned long at)
{
	return pmd_offset(pud_offset(p4d_offset(pgd_offset(mm, at), at), at), at);
}

/* Where the page is that the tables have at `at`, NOTHING when they have none. */
static unsigned long __init entered(struct mm_struct *mm, unsigned long at)
{
	pte_t *pte = pte_offset_map(table_at(mm, at), at);
	unsigned long where = NOTHING;

	if (pte) {
		if (pte_present(ptep_get(pte)))
			where = pte_pfn(ptep_get(pte)) << PAGE_SHIFT;
		pte_unmap(pte);
	}
	return where;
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
		told = 0;
		result = hosted_call_for_range(calls[at].number, calls[at].arguments);
		if (result != (calls[at].number == __NR_mmap ? AT : 0))
			return "a call for pages failed";
		/* Pages that lie apart in the kernel's memory take a call each. */
		if (!told || told > PAGES / 2)
			return calls[at].wrong;
		for (page = 0; page < PAGES; page++)
			if (knows[page] == NOTHING ||
			    knows[page] != entered(mm, AT + page * PAGE_SIZE))
				return "the host lacks a page that a call asked for";
	}
	return NULL;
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
	return asked_for(mm);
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
