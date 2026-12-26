/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The memory of a program as the host's process for it has it.
 *
 * The page tables of a program's pmap are what they are on a processor, and the only record of what
 * is where. The host shows the program what they say. That follows them as the kernel's own window
 * does (hosted_pmap.c): where the kernel would flush a TLB, and where it has entered a page.
 *
 * No processor walks these tables, so nobody but this file writes down that a page was used or
 * written. The host shows a page only once it counts as used, and lets it be written only once it
 * counts as written. A program that touches one before that comes to hosted_space_touch(), which does
 * what a processor does as it walks the tables.
 *
 * The kernel reaches a program's memory through the tables too, under the lock that everything the
 * host shows is changed with. Whoever takes a page away waits for that lock before the page is used
 * for something else, as on a machine it waits for the other processors to have flushed theirs.
 */
#include <mach/mach_types.h>
#include <mach/vm_param.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/simple_lock.h>
#include <kern/startup.h>
#include <kern/thread.h>
#include <kern/thread_call.h>
#include <kern/kalloc.h>
#include <kern/locks.h>
#include <vm/cpm_internal.h>
#include <vm/pmap.h>
#include <vm/vm_kern_xnu.h>
#include <vm/vm_map_internal.h>
#include <vm/vm_page_internal.h>
#include <i386/machine_routines.h>
#include <i386/pmap_internal.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_pmap.h>
#include <hosted/hosted_space.h>

/* What a space needs for the host's use as long as its process lives: pages that follow each other. */
#define QUEUE_PAGES             (1u << HOSTED_QUEUE_ORDER)

struct hosted_queue {
	struct hosted_queue *next;      /* in `leaving` */
	unsigned long at;               /* where it begins in the kernel's memory */
	vm_page_t pages;
};

/* Those whose space is closed and whose process may still read and write them. */
static struct hosted_queue *leaving;
SIMPLE_LOCK_DECLARE(leaving_lock, 0);
static thread_call_t queues_call;

/* Held while the first thread of a program has the host's pages of its process set aside. */
static LCK_GRP_DECLARE(host_pages_group, "hosted_host_pages");
static LCK_MTX_DECLARE(host_pages_lock, &host_pages_group);

static struct {
	uint64_t map_calls;
	uint64_t map_pages;
	uint64_t unmap_calls;
	uint64_t touches;
	uint32_t open;
} counts;

static void
queue_free(struct hosted_queue *queue)
{
	vm_page_t page = queue->pages;

	while (page != VM_PAGE_NULL) {
		vm_page_t next = NEXT_PAGE(page);

		*NEXT_PAGE_PTR(page) = VM_PAGE_NULL;
		VM_PAGE_FREE(page);
		page = next;
	}
	kfree_type(struct hosted_queue, queue);
}

/* The processes of closed spaces are gone, and the host names the queues they had. */
static void
queues_came(__unused thread_call_param_t one, __unused thread_call_param_t two)
{
	unsigned long ats[16] = { 0 };
	unsigned long count;

	do {
		count = hosted_table->queues_free(ats, sizeof(ats) / sizeof(ats[0]));
		for (unsigned long i = 0; i < count; i++) {
			struct hosted_queue **link, *queue = NULL;

			simple_lock(&leaving_lock, LCK_GRP_NULL);
			for (link = &leaving; (queue = *link) != NULL && queue->at != ats[i];
			    link = &queue->next) {
			}
			if (queue != NULL) {
				*link = queue->next;
			}
			simple_unlock(&leaving_lock);
			if (queue == NULL) {
				panic("the host gave back a queue at %#lx, which no space had", ats[i]);
			}
			queue_free(queue);
		}
	} while (count == sizeof(ats) / sizeof(ats[0]));
}

static void
queues_call_make(void)
{
	queues_call = thread_call_allocate_with_options(queues_came, NULL, THREAD_CALL_PRIORITY_KERNEL,
	    THREAD_CALL_OPTIONS_ONCE);
}
STARTUP(THREAD_CALL, STARTUP_RANK_MIDDLE, queues_call_make);

void
hosted_queues_came(void)
{
	(void)thread_call_enter(queues_call);
}

bool
hosted_space_open(pmap_t pmap)
{
	struct hosted_queue *queue = kalloc_type(struct hosted_queue, Z_WAITOK_ZERO_NOFAIL);

	if (cpm_allocate(ptoa(QUEUE_PAGES), &queue->pages, 0, 0, TRUE, KMA_ZERO) != KERN_SUCCESS) {
		kfree_type(struct hosted_queue, queue);
		return false;
	}
	queue->at = hosted_memory_at(ptoa((pmap_paddr_t)VM_PAGE_GET_PHYS_PAGE(queue->pages)));
	simple_lock_init(&pmap->pm_space_lock, 0);
	pmap->pm_space = hosted_table->space_open(queue->at, QUEUE_PAGES);
	if (pmap->pm_space == 0) {
		queue_free(queue);
		return false;
	}
	pmap->pm_space_queue = queue;
	os_atomic_inc(&counts.open, relaxed);
	return true;
}

/*
 * `pages` pages of `map` that are the host's: at any free address, with nothing of the program there now or
 * later. The program cannot take them away, map over them or use them, and a program made by fork, which has
 * a process of its own, does not get them. 0 when there is no room.
 */
static vm_map_offset_t
set_aside(vm_map_t map, unsigned long pages)
{
	vm_map_offset_t at = 0;

	if (vm_map_enter(map, &at, ptoa(pages), 0,
	    VM_MAP_KERNEL_FLAGS_ANYWHERE_PERMANENT(.vmf_random_addr = true, .vmkf_no_soft_limit = true),
	    VM_OBJECT_NULL, 0, FALSE, VM_PROT_NONE, VM_PROT_NONE, VM_INHERIT_NONE) != KERN_SUCCESS) {
		return 0;
	}
	return at;
}

bool
hosted_space_host_pages(vm_map_t map)
{
	pmap_t pmap = map->pmap;
	vm_map_offset_t at;

	/* A host whose compartments keep its own code apart needs none. */
	if (hosted_table->host_pages == 0 || os_atomic_load(&pmap->pm_space_host, acquire) != 0) {
		return true;
	}
	lck_mtx_lock(&host_pages_lock);
	at = pmap->pm_space_host;
	if (at == 0) {
		at = set_aside(map, hosted_table->host_pages);
		if (at != 0) {
			hosted_table->space_host(pmap->pm_space, at);
			os_atomic_store(&pmap->pm_space_host, at, release);
		}
	}
	lck_mtx_unlock(&host_pages_lock);
	return at != 0;
}

bool
hosted_space_thread_pages(vm_map_t map, vm_map_offset_t *at)
{
	vm_map_offset_t off;

	*at = 0;
	if (hosted_table->host_thread_pages == 0) {
		return true;
	}
	/* Those of threads that ended, once nothing of the host's is there any more. */
	while ((off = hosted_table->guest_pages_free(map->pmap->pm_space)) != 0) {
		(void)vm_map_remove_guard(map, off, off + ptoa(hosted_table->host_thread_pages),
		    VM_MAP_REMOVE_IMMUTABLE, KMEM_GUARD_NONE);
	}
	*at = set_aside(map, hosted_table->host_thread_pages);
	return *at != 0;
}

/* Nobody uses the pmap any more. */
void
hosted_space_close(pmap_t pmap)
{
	struct hosted_queue *queue = pmap->pm_space_queue;

	if (pmap->pm_space == 0) {
		return;
	}
	/* In the list first: the host may name it before space_close() is back here. */
	simple_lock(&leaving_lock, LCK_GRP_NULL);
	queue->next = leaving;
	leaving = queue;
	simple_unlock(&leaving_lock);

	/* Pages of this space may be in an object that another one has too. */
	if (hosted_table->space_close(pmap->pm_space, 1) != 0) {
		struct hosted_queue **link;

		simple_lock(&leaving_lock, LCK_GRP_NULL);
		for (link = &leaving; *link != queue; link = &(*link)->next) {
		}
		*link = queue->next;
		simple_unlock(&leaving_lock);
		queue_free(queue);
	}
	pmap->pm_space = 0;
	pmap->pm_space_host = 0;
	pmap->pm_space_queue = NULL;
	os_atomic_dec(&counts.open, relaxed);
}

/*
 * The entry of an address, which may be that of a large page, and how much the entry speaks of. NULL
 * when there is no table for it, and then how much the missing one would.
 */
static pt_entry_t *
entry_of(pmap_t pmap, vm_map_offset_t va, vm_map_size_t *covers)
{
	pdpt_entry_t *pdpte = pmap64_pdpt(pmap, va);
	pd_entry_t *pde;

	if (pdpte == NULL) {
		*covers = NBPML4;
		return NULL;
	}
	if ((*pdpte & INTEL_PTE_VALID) == 0) {
		*covers = NBPDPT;
		return NULL;
	}
	pde = pmap_pde(pmap, va);
	*covers = I386_LPGBYTES;
	if (pde == NULL || (*pde & INTEL_PTE_VALID) == 0) {
		return NULL;
	}
	if (*pde & INTEL_PTE_PS) {
		return pde;
	}
	*covers = PAGE_SIZE;
	return pmap_pte(pmap, va);
}

/* What a program may do with a page now, without anybody being told. */
static unsigned int
shown_access(pt_entry_t entry)
{
	if ((entry & INTEL_PTE_VALID) == 0 || (entry & INTEL_PTE_REF) == 0) {
		return 0;
	}
	return HOSTED_ACCESS_READ | (entry & INTEL_PTE_NX ? 0 : HOSTED_ACCESS_EXECUTE) |
	       ((entry & INTEL_PTE_WRITE) && (entry & INTEL_PTE_MOD) ? HOSTED_ACCESS_WRITE : 0);
}

struct run {
	vm_map_offset_t va;
	unsigned long pages;
	unsigned long at;
	unsigned int access;    /* 0: nothing is there */
};

static void
show(pmap_t pmap, const struct run *run)
{
	if (run->pages == 0) {
		return;
	}
	if (run->access == 0) {
		hosted_table->space_unmap(pmap->pm_space, run->va, run->pages);
		os_atomic_inc(&counts.unmap_calls, relaxed);
		return;
	}
	hosted_table->space_map(pmap->pm_space, run->va, run->pages, run->at, run->access);
	os_atomic_inc(&counts.map_calls, relaxed);
	os_atomic_add(&counts.map_pages, run->pages, relaxed);
}

void
hosted_space_follow(pmap_t pmap, vm_map_offset_t start, vm_map_offset_t end)
{
	struct run run = { 0 };
	vm_map_offset_t va = MAX(trunc_page_64(start), hosted_table->user_start);

	/* The last page of all addresses is where the kernel ends when it means all of them. */
	end = MIN(end, hosted_table->user_end);
	if (pmap->pm_space == 0 || va >= end) {
		return;
	}
	simple_lock(&pmap->pm_space_lock, LCK_GRP_NULL);
	while (va < end) {
		vm_map_size_t covers;
		pt_entry_t *ptep = entry_of(pmap, va, &covers);
		vm_map_offset_t next = MIN((va + covers) & ~(covers - 1), end);
		unsigned long pages = atop(next - va), at = 0;
		unsigned int access = 0;

		if (ptep != NULL) {
			pt_entry_t entry = os_atomic_load(ptep, acquire);

			access = shown_access(entry);
			if (access != 0) {
				at = hosted_memory_at(pte_to_pa(entry) + (va & (covers - 1)));
			}
		}
		if (run.pages != 0 && run.access == access &&
		    (access == 0 || run.at + ptoa(run.pages) == at)) {
			run.pages += pages;
		} else {
			show(pmap, &run);
			run = (struct run){ .va = va, .pages = pages, .at = at, .access = access };
		}
		va = next;
	}
	show(pmap, &run);
	simple_unlock(&pmap->pm_space_lock);
}

void
hosted_space_flush(pmap_t pmap, vm_map_offset_t start, vm_map_offset_t end)
{
	if (pmap->pm_space == 0) {
		return;
	}
	hosted_space_follow(pmap, start, end);
	/* The caller uses the pages for something else next. */
	hosted_table->space_settle(pmap->pm_space);
}

/* Counts a page as used, and as written for a write, as a processor does. The entry, or 0. */
static pt_entry_t
use(pt_entry_t *ptep, unsigned int access)
{
	pt_entry_t entry, with;

	do {
		entry = os_atomic_load(ptep, acquire);
		if ((entry & INTEL_PTE_VALID) == 0 ||
		    ((access & HOSTED_ACCESS_WRITE) && (entry & INTEL_PTE_WRITE) == 0) ||
		    ((access & HOSTED_ACCESS_EXECUTE) && (entry & INTEL_PTE_NX))) {
			return 0;
		}
		with = entry | INTEL_PTE_REF | (access & HOSTED_ACCESS_WRITE ? INTEL_PTE_MOD : 0);
	} while (with != entry && !pmap_cmpx_pte(ptep, entry, with));
	return with;
}

void
hosted_space_used(pt_entry_t *ptep, vm_prot_t how)
{
	if (how & (VM_PROT_READ | VM_PROT_WRITE | VM_PROT_EXECUTE)) {
		(void)use(ptep, how & VM_PROT_WRITE ? HOSTED_ACCESS_WRITE : HOSTED_ACCESS_READ);
	}
}

pmap_paddr_t
hosted_space_page(pmap_t pmap, vm_map_offset_t va, unsigned int access)
{
	vm_map_size_t covers;
	pt_entry_t *ptep, entry;

	if (va < hosted_table->user_start || va >= hosted_table->user_end) {
		return 0;
	}
	ptep = entry_of(pmap, va, &covers);
	entry = ptep == NULL ? 0 : use(ptep, access);
	return entry == 0 ? 0 : pte_to_pa(entry) + (va & (covers - 1));
}

bool
hosted_space_touch(pmap_t pmap, vm_map_offset_t va, unsigned int access)
{
	if (hosted_space_page(pmap, va, access) == 0) {
		return false;
	}
	os_atomic_inc(&counts.touches, relaxed);
	hosted_space_follow(pmap, va, va + 1);
	return true;
}

void
hosted_space_report(void)
{
	printf("dsx: programs' memory: %u spaces open, %llu pages shown in %llu calls, %llu calls took "
	    "pages away, %llu touches found an entry\n", counts.open, counts.map_pages, counts.map_calls,
	    counts.unmap_calls, counts.touches);
}
