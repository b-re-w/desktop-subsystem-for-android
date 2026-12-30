// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Says in the kernel's log what the kernel's memory is used for, after each census (census.c). Only a
 * kernel that is made to be measured has it (HOSTED_TEST_RESIDENT).
 *
 * Every page of the kernel's memory is put under one use. For each use there are three numbers of KiB:
 *
 *   all		its pages
 *   committed	those in a piece of 64 KiB that the host keeps ready (memory_ready)
 *   in memory	those the host has in memory now, for this process or one of the guest's (memory_held)
 *
 * A page that is committed and not in memory was never touched, or the host took it away, or its bytes
 * are in the memory of the process that uses it. After that come the caches of the slab allocator by
 * name, with what their objects need and how many there are; the areas of vmalloc by who made them;
 * the lowest page tables of all processes by what is in them, as one that has only pages of files could
 * be made again from the files, and by what their mappings are, with how many mappings there are; how many threads and cgroups there are, and what each takes;
 * what the kernel's own threads are for; where sysfs and the cgroups have many files; and the
 * pieces and the pages of records by how many of their pages keep them. A piece goes back to the host as a whole, so the
 * last table says how much one page that stays costs.
 *
 * It keeps nothing between two times. While it looks it takes a bit for each page of the kernel's memory.
 * The records are read as they are, without a lock: what changes meanwhile makes the numbers wrong by
 * that much.
 */

#include <linux/alloc_tag.h>
#include <linux/bitmap.h>
#include <linux/cgroup.h>
#include <linux/cpumask.h>
#include <linux/fs.h>
#include <linux/kernfs.h>
#include <linux/kobject.h>
#include <linux/kthread.h>
#include <linux/log2.h>
#include <linux/memcontrol.h>
#include <linux/memory_hotplug.h>
#include <linux/mm.h>
#include <linux/mm_inline.h>
#include <linux/pageblock-flags.h>
#include <linux/pagemap.h>
#include <linux/pagewalk.h>
#include <linux/percpu.h>
#include <linux/pgtable.h>
#include <linux/pid.h>
#include <linux/pid_namespace.h>
#include <linux/sched.h>
#include <linux/sched/mm.h>
#include <linux/sched/stat.h>
#include <linux/sched/task.h>
#include <linux/sizes.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/vmalloc.h>
#include <linux/vmstat.h>
#include <linux/workqueue.h>

#include <asm/host.h>
#include <asm/own.h>
#include <asm/records.h>
#include <asm/report.h>
#include <asm/processor.h>
#include <asm/sections.h>
#include <asm/tlbflush.h>

#include "../fs/places.h"
#include "../../../fs/kernfs/kernfs-internal.h"
#include "../../../mm/slab.h"

enum use {
	USE_VMALLOC,
	USE_SLAB,
	USE_LARGE_KMALLOC,
	USE_TABLES,
	USE_ANONYMOUS,
	USE_ANONYMOUS_FORKED,
	USE_AWAY,
	USE_SHMEM,
	USE_BUFFERS,
	USE_FILES,
	USE_NOBODY,
	USE_RESERVED,
	USE_DRIVERS,
	USE_OTHER,
	/* From here on nothing keeps the page. */
	USE_FREE,
	USES,
};

static const char *const names[USES] = {
	[USE_VMALLOC]		= "vmalloc (stacks, per-CPU)",
	[USE_SLAB]		= "slab",
	[USE_LARGE_KMALLOC]	= "kmalloc past slab",
	[USE_TABLES]		= "page tables",
	[USE_ANONYMOUS]		= "anonymous of one process",
	[USE_ANONYMOUS_FORKED]	= "anonymous of several since a fork",
	[USE_AWAY]		= "in the memory of its process",
	[USE_SHMEM]		= "shared memory",
	[USE_BUFFERS]		= "buffers of disks",
	[USE_FILES]		= "files",
	[USE_NOBODY]		= "lists of the CPUs, rests of blocks",
	[USE_RESERVED]		= "reserved at the start",
	[USE_DRIVERS]		= "drivers' pages that programs map",
	[USE_OTHER]		= "other, no use known",
	[USE_FREE]		= "free",
};

#define KIB(pages)	((unsigned long)(pages) << (PAGE_SHIFT - 10))
#define PIECE		(1UL << (HOSTED_READY_SHIFT - PAGE_SHIFT))
#define CACHES		256
#define AREAS		64
/* Pieces with at most so many pages that keep them are told by what those pages are. */
#define FEW		4
/* So many records of pages are in a page, or in a part of one where a record is of another length. */
#define RECORDS		(PAGE_SIZE / sizeof(struct page))

/* Pages of records by how many of the pages they are of are used: up to so many. */
static const unsigned int used_up_to[] = { 4, RECORDS / 4, RECORDS * 3 / 4, RECORDS };
#define USED_GROUPS	ARRAY_SIZE(used_up_to)

struct resident {
	unsigned long pages;
	/* A bit for each page that vmalloc maps. */
	unsigned long *mapped;
	/* Which pages of the block at `asked` are in memory. */
	unsigned long asked;
	unsigned char *there;

	unsigned long all[USES], committed[USES], in[USES];

	struct {
		const struct kmem_cache *cache;
		unsigned long pages, in, objects;
	} caches[CACHES];

	struct {
		const void *caller;
		unsigned long pages;
	} areas[AREAS];
	unsigned long area_from, area_to;
	unsigned int area;

	/* The piece that is looked at: how many of its pages keep it, and what they are. */
	unsigned long piece;
	unsigned int keep, keep_in, idle_in;
	unsigned int keeps[USES];
	/* By how many pages keep a committed piece: pieces, and pages in memory that keep it or not. */
	unsigned long pieces[PIECE + 1], pieces_keep_in[PIECE + 1], pieces_idle_in[PIECE + 1];
	/* What the pages are that keep pieces with FEW of them at most, and how many pieces have one. */
	unsigned long few[USES], few_pieces[USES];

	/* The page of records that is looked at: how many of its pages are used, and for what. */
	unsigned long record;
	unsigned int used, used_for[USES];
	/* Whether a free block begins there, whose first record is read. */
	bool begins;
	/* Pages of records in each group, what the pages of theirs are for, and those with a free block's first alone. */
	unsigned long records[USED_GROUPS], records_for[USED_GROUPS][USES], only_first;
};

static bool is_ready(unsigned long pfn)
{
	const unsigned long *ready = hosted_host->memory_ready;

	return !ready || test_bit(pfn >> (HOSTED_READY_SHIFT - PAGE_SHIFT), ready);
}

static bool in_memory(struct resident *it, unsigned long pfn)
{
	unsigned long block = ALIGN_DOWN(pfn, pageblock_nr_pages);

	if (!is_ready(pfn))
		return false;
	if (block != it->asked) {
		hosted_host->memory_held(PFN_PHYS(block), pageblock_nr_pages, it->there);
		it->asked = block;
	}
	return it->there[pfn - block];
}

static int note_mapped(pte_t *pte, unsigned long address, void *data)
{
	struct resident *it = data;
	pte_t entry = ptep_get(pte);
	struct vm_struct *area;

	if (!pte_present(entry) || pte_pfn(entry) >= it->pages)
		return 0;
	__set_bit(pte_pfn(entry), it->mapped);
	if (address < it->area_from || address >= it->area_to) {
		area = find_vm_area((void *)address);
		it->area_from = area ? (unsigned long)area->addr : address;
		it->area_to = area ? it->area_from + area->size : address + PAGE_SIZE;
		for (it->area = 0; it->area < AREAS - 1; it->area++)
			if (!it->areas[it->area].pages ||
			    it->areas[it->area].caller == (area ? area->caller : NULL))
				break;
		it->areas[it->area].caller = area ? area->caller : NULL;
	}
	it->areas[it->area].pages++;
	return 0;
}

static enum use use_of(struct resident *it, unsigned long pfn, struct page *page)
{
	struct folio *folio = page_folio(page);
	struct address_space *mapping;

	if (test_bit(pfn, it->mapped))
		return USE_VMALLOC;
	if (PageReserved(page))
		return USE_RESERVED;
	if (folio_test_slab(folio))
		return USE_SLAB;
	if (folio_test_large_kmalloc(folio))
		return USE_LARGE_KMALLOC;
	if (PageTable(page))
		return USE_TABLES;
	if (!folio_ref_count(folio))
		return USE_NOBODY;
	if (hosted_page_elsewhere(page_address(page)))
		return USE_AWAY;
	if (folio_test_anon(folio))
		return folio_mapcount(folio) > 1 ? USE_ANONYMOUS_FORKED : USE_ANONYMOUS;
	/* Read once, and the inode with it: a file that goes meanwhile leaves its memory be. */
	mapping = folio_mapping(folio);
	if (mapping) {
		struct inode *host = READ_ONCE(mapping->host);

		if (folio_test_swapbacked(folio))
			return USE_SHMEM;
		return host && S_ISBLK(host->i_mode) ? USE_BUFFERS : USE_FILES;
	}
	return folio_mapped(folio) ? USE_DRIVERS : USE_OTHER;
}

static void note_slab(struct resident *it, struct page *page, bool in)
{
	struct folio *folio = page_folio(page);
	struct slab *slab = folio_slab(folio);
	const struct kmem_cache *cache = slab ? READ_ONCE(slab->slab_cache) : NULL;
	unsigned int i;

	for (i = 0; i < CACHES - 1; i++)
		if (!it->caches[i].pages || it->caches[i].cache == cache)
			break;
	it->caches[i].cache = cache;
	it->caches[i].pages++;
	it->caches[i].in += in;
	if (slab && page == slab_page(slab))
		it->caches[i].objects += slab->inuse;
}

/* The piece that was looked at is over. */
static void end_piece(struct resident *it)
{
	enum use use;

	if (it->piece != ULONG_MAX && is_ready(it->piece)) {
		it->pieces[it->keep]++;
		it->pieces_keep_in[it->keep] += it->keep_in;
		it->pieces_idle_in[it->keep] += it->idle_in;
		for (use = 0; use < USES && it->keep <= FEW; use++) {
			it->few[use] += it->keeps[use];
			it->few_pieces[use] += !!it->keeps[use];
		}
	}
	it->keep = it->keep_in = it->idle_in = 0;
	memset(it->keeps, 0, sizeof(it->keeps));
}

/* The page of records that was looked at is over. */
static void end_record(struct resident *it)
{
	unsigned int group;
	enum use use;

	if (it->used) {
		for (group = 0; it->used > used_up_to[group]; group++)
			;
		it->records[group]++;
		for (use = 0; use < USES; use++)
			it->records_for[group][use] += it->used_for[use];
	} else if (it->begins) {
		it->only_first++;
	}
	it->used = 0;
	it->begins = false;
	memset(it->used_for, 0, sizeof(it->used_for));
}

static void note(struct resident *it, enum use use, unsigned long pfn, struct page *page)
{
	unsigned long piece = ALIGN_DOWN(pfn, PIECE);
	bool in = in_memory(it, pfn);

	if (piece != it->piece) {
		end_piece(it);
		it->piece = piece;
	}
	if (pfn / RECORDS != it->record) {
		end_record(it);
		it->record = pfn / RECORDS;
	}
	if (use != USE_FREE) {
		it->used++;
		it->used_for[use]++;
	}
	it->all[use]++;
	it->committed[use] += is_ready(pfn);
	it->in[use] += in;
	if (use == USE_FREE || use == USE_AWAY) {
		it->idle_in += in;
	} else {
		it->keep++;
		it->keep_in += in;
		it->keeps[use]++;
	}
	if (use == USE_SLAB)
		note_slab(it, page, in);
}

static void look(struct resident *it)
{
	unsigned long pfn, pages, i;

	apply_to_existing_page_range(&init_mm, VMALLOC_START, VMALLOC_END - VMALLOC_START,
				     note_mapped, it);
	for (pfn = 0; pfn < it->pages; pfn += pages) {
		struct page *page = pfn_to_page(pfn);
		enum use use = USE_FREE;

		pages = 1;
		if (IS_ALIGNED(pfn, pageblock_nr_pages))
			cond_resched();
		rcu_read_lock();
		if (IS_ALIGNED(pfn, pageblock_nr_pages) && !pfn_to_online_page(pfn)) {
			/* Inside a free block, and its records may not be there: they are not read. */
			pages = min(pageblock_nr_pages, it->pages - pfn);
		} else if (PageBuddy(page)) {
			unsigned int order = READ_ONCE(page_private(page));

			if (order <= MAX_PAGE_ORDER && IS_ALIGNED(pfn, 1UL << order))
				pages = min(1UL << order, it->pages - pfn);
		} else {
			use = use_of(it, pfn, page);
		}
		for (i = 0; i < pages; i++) {
			note(it, use, pfn + i, page);
			/* The allocator reads the first record of a free block, and no other of it. */
			it->begins |= !i && use == USE_FREE && pfn_to_online_page(pfn);
		}
		rcu_read_unlock();
	}
	end_piece(it);
	end_record(it);
}

/* How many free pages the processors keep on lists of their own. */
static unsigned long on_lists(void)
{
	unsigned long pages = 0;
	struct zone *zone;
	int cpu;

	for_each_populated_zone(zone)
		for_each_online_cpu(cpu)
			pages += READ_ONCE(per_cpu_ptr(zone->per_cpu_pageset, cpu)->count);
	return pages;
}

static void say_uses(const struct resident *it)
{
	unsigned long all = 0, committed = 0, in = 0;
	enum use use;

	pr_info("resident: %-36s %10s %10s %10s KiB\n", "use", "all", "committed", "in memory");
	for (use = 0; use < USES; use++) {
		pr_info("resident: %-36s %10lu %10lu %10lu\n", names[use], KIB(it->all[use]),
			KIB(it->committed[use]), KIB(it->in[use]));
		all += it->all[use];
		committed += it->committed[use];
		in += it->in[use];
	}
	pr_info("resident: %-36s %10lu %10lu %10lu\n", "together", KIB(all), KIB(committed), KIB(in));
	pr_info("resident: the lists of the CPUs have %lu KiB of the pages of nobody, and the rest are parts of larger blocks in use\n",
		KIB(on_lists()));
	pr_info("resident: beside it: records of pages %lu KiB there, table of who has a page %lu KiB; for this table %lu KiB\n",
		KIB(hosted_records_there()),
		hosted_owners_there() * (1UL << (hosted_host->page_owners_shift - PAGE_SHIFT)) * 16 >> 10,
		BITS_TO_LONGS(it->pages) * sizeof(long) >> 10);
	pr_info("resident: per-CPU: %lu KiB in all for %u processors that can be and %u that are, %lu KiB of each the kernel's own\n",
		KIB(pcpu_nr_pages()), num_possible_cpus(), num_online_cpus(),
		(unsigned long)(__per_cpu_end - __per_cpu_start) >> 10);
}

static void say_names(const struct resident *it)
{
	unsigned int i;

	for (i = 0; i < CACHES && it->caches[i].pages; i++) {
		const struct kmem_cache *cache = it->caches[i].cache;

		pr_info("resident: slab %-26s %8lu KiB, %8lu in memory, %8lu objects of %5u need %8lu KiB\n",
			cache ? cache->name : "(changed meanwhile, or more than fit)",
			KIB(it->caches[i].pages), KIB(it->caches[i].in), it->caches[i].objects,
			cache ? cache->size : 0,
			cache ? it->caches[i].objects * cache->size >> 10 : 0);
	}
	for (i = 0; i < AREAS && it->areas[i].pages; i++)
		pr_info("resident: vmalloc %8lu KiB by %pS\n", KIB(it->areas[i].pages),
			it->areas[i].caller);
}

static void say_pieces(const struct resident *it)
{
	unsigned int keep;
	enum use use;

	for (keep = 0; keep <= PIECE; keep++)
		pr_info("resident: %2u pages keep %6lu pieces of %lu KiB: %8lu KiB committed, %8lu of them in memory, and %8lu more that nothing keeps\n",
			keep, it->pieces[keep], KIB(PIECE), KIB(it->pieces[keep] * PIECE),
			KIB(it->pieces_keep_in[keep]), KIB(it->pieces_idle_in[keep]));
	for (use = 0; use < USES; use++)
		if (it->few[use])
			pr_info("resident: in the pieces that 1 to %u pages keep: %6lu pages in %6lu pieces are %s\n",
				FEW, it->few[use], it->few_pieces[use], names[use]);
}

/*
 * How full the pages of records are, as a page of them stays for one page that is used. Those inside large free
 * blocks went back, and are in no number here.
 */
static void say_records(const struct resident *it)
{
	unsigned long all = 0;
	unsigned int group;
	enum use use;

	for (group = 0; group < USED_GROUPS; group++)
		all += it->records[group];
	pr_info("resident: records: %lu pages of them have a page that is used (%lu KiB), and %lu more only the first of a free block\n",
		all, KIB(all), it->only_first);
	for (group = 0; group < USED_GROUPS; group++) {
		pr_info("resident: records: %6lu pages of them have %2u to %2lu used pages of %lu\n", it->records[group],
			group ? used_up_to[group - 1] + 1 : 1, (unsigned long)used_up_to[group], RECORDS);
		/* Of the emptier ones, what their pages are for: some uses can go elsewhere. */
		for (use = 0; use < USES && group < 2; use++)
			if (it->records_for[group][use])
				pr_info("resident: records: %6lu pages in those are %s\n",
					it->records_for[group][use], names[use]);
	}
}

/* What a mapping of a process is, as far as its file or its name says. */
enum kind {
	KIND_FILE,
	KIND_BSS,
	KIND_HEAP,
	KIND_JAVA,
	KIND_STACK,
	KIND_OTHER,
	KINDS,
};

static const char *const kinds[KINDS] = {
	[KIND_FILE]	= "files, as libraries",
	[KIND_BSS]	= "what follows a library's file",
	[KIND_HEAP]	= "the allocator's (scudo, malloc)",
	[KIND_JAVA]	= "ART's",
	[KIND_STACK]	= "threads' stacks and records",
	[KIND_OTHER]	= "others",
};

static enum kind kind_of(struct vm_area_struct *vma)
{
	struct anon_vma_name *name;

	if (!vma)
		return KIND_OTHER;
	if (vma->vm_file)
		return KIND_FILE;
	if (vma_is_initial_stack(vma))
		return KIND_STACK;
	/* Held for reading, so the name stays as long as this looks at it. */
	name = anon_vma_name(vma);
	if (!name)
		return KIND_OTHER;
	if (strstarts(name->name, ".bss"))
		return KIND_BSS;
	if (strstarts(name->name, "scudo") || strstarts(name->name, "libc_malloc"))
		return KIND_HEAP;
	if (strstarts(name->name, "dalvik"))
		return KIND_JAVA;
	if (strstarts(name->name, "stack") || strstarts(name->name, "thread") ||
	    strstarts(name->name, "bionic_tls") || strstarts(name->name, "shadow"))
		return KIND_STACK;
	return KIND_OTHER;
}

/* The lowest page tables of processes, by what their entries are. */
struct tables {
	pmd_t *last;
	/* Those with entries of one kind alone, those with that kind among others, and all mappings. */
	unsigned long alone[KINDS], among[KINDS], mappings[KINDS];
	unsigned long mixed, spaces, bytes;
	unsigned long empty, files, own;
	/* Entries that are there, in the tables of files alone and in the others. */
	unsigned long files_in, own_in;
};

/* What so many of the lowest tables take. Several are in a page (mm/tables.c). */
#define TABLES_KIB(tables)	((tables) * HOSTED_TABLE_LEAST >> 10)

static int look_at_table(pmd_t *pmd, unsigned long address, unsigned long end, struct mm_walk *walk)
{
	unsigned int at, there = 0, own = 0;
	struct tables *tables = walk->private;
	struct vm_area_struct *vma = NULL;
	unsigned long base = address & PMD_MASK;
	unsigned int seen = 0;
	pte_t *start, *pte;
	enum kind kind;
	spinlock_t *lock;

	/* Several mappings can be in one table: it is looked at whole, the first time. */
	if (pmd == tables->last)
		return 0;
	tables->last = pmd;
	start = pte_offset_map_lock(walk->mm, pmd, address & PMD_MASK, &lock);
	if (!start)
		return 0;
	for (at = 0, pte = start; at < PTRS_PER_PTE; at++, pte++) {
		pte_t entry = ptep_get(pte);

		if (pte_none(entry))
			continue;
		there++;
		if (!vma || base + at * PAGE_SIZE >= vma->vm_end) {
			vma = vma_lookup(walk->mm, base + at * PAGE_SIZE);
			seen |= BIT(kind_of(vma));
		}
		/* What is not there now but known, as a page on its way, is in no file. */
		if (!pte_present(entry))
			own++;
		else if (!pte_special(entry) && pfn_valid(pte_pfn(entry)))
			own += folio_test_anon(page_folio(pfn_to_page(pte_pfn(entry))));
	}
	pte_unmap_unlock(start, lock);
	for (kind = 0; kind < KINDS; kind++) {
		tables->alone[kind] += seen == BIT(kind);
		tables->among[kind] += (seen & BIT(kind)) && !is_power_of_2(seen);
	}
	tables->mixed += seen && !is_power_of_2(seen);
	if (!there) {
		tables->empty++;
	} else if (!own) {
		tables->files++;
		tables->files_in += there;
	} else {
		tables->own++;
		tables->own_in += there;
	}
	return 0;
}

static void say_tables(void)
{
	static const struct mm_walk_ops ops = {
		.pmd_entry = look_at_table,
		.walk_lock = PGWALK_RDLOCK,
	};
	struct tables tables = {};
	struct vm_area_struct *vma;
	enum kind kind;
	int number = 1;

	for (;; number++) {
		struct mm_struct *mm = NULL;
		struct task_struct *task;
		struct pid *pid;

		rcu_read_lock();
		pid = find_ge_pid(number, &init_pid_ns);
		if (!pid) {
			rcu_read_unlock();
			break;
		}
		number = pid_nr(pid);
		task = pid_task(pid, PIDTYPE_TGID);
		if (task)
			get_task_struct(task);
		rcu_read_unlock();
		if (!task)
			continue;
		mm = get_task_mm(task);
		put_task_struct(task);
		if (!mm)
			continue;
		tables.last = NULL;
		mmap_read_lock(mm);
		walk_page_range(mm, 0, TASK_SIZE, &ops, &tables);
		{
			VMA_ITERATOR(each, mm, 0);

			for_each_vma(each, vma)
				tables.mappings[kind_of(vma)]++;
		}
		tables.spaces++;
		tables.bytes += mm_pgtables_bytes(mm);
		mmap_read_unlock(mm);
		mmput_async(mm);
		cond_resched();
	}
	pr_info("resident: lowest page tables: %lu KiB have only pages of files (%lu entries), %lu KiB have pages of the process (%lu entries), %lu KiB have nothing\n",
		TABLES_KIB(tables.files), tables.files_in, TABLES_KIB(tables.own), tables.own_in,
		TABLES_KIB(tables.empty));
	pr_info("resident: page tables of %lu processes: %lu KiB in all levels, %lu KiB of the lowest have more than one kind\n",
		tables.spaces, tables.bytes >> 10, TABLES_KIB(tables.mixed));
	pr_info("resident: the pages that all page tables lie in, the kernel's own too: %lu KiB\n",
		KIB(global_node_page_state(NR_PAGETABLE)));
	for (kind = 0; kind < KINDS; kind++)
		pr_info("resident: lowest page tables for %-32s %8lu KiB alone, %8lu KiB among others; %8lu mappings\n",
			kinds[kind], TABLES_KIB(tables.alone[kind]), TABLES_KIB(tables.among[kind]),
			tables.mappings[kind]);
}

/* The places in the source that hold the most, in a kernel that knows them (tests/sites.config). */
static void say_sites(void)
{
#ifdef CONFIG_MEM_ALLOC_PROFILING
	const size_t most = 300;
	struct codetag_bytes *sites = kvcalloc(most, sizeof(*sites), GFP_KERNEL);
	size_t i, count;

	if (!sites)
		return;
	count = alloc_tag_top_users(sites, most, true);
	for (i = 0; i < count && sites[i].bytes >= SZ_16K; i++) {
		struct codetag *at = sites[i].ct;

		pr_info("resident: site %8lld KiB in %8llu by %s:%u %s\n", sites[i].bytes >> 10,
			alloc_tag_read(ct_to_alloc_tag(at)).calls, at->filename, at->lineno,
			at->function);
	}
	kvfree(sites);
#endif
}

/*
 * What sleeping threads have of their programs' stacks below their stack pointers, which nobody reads: only of
 * stacks that Android's C library made, by the name it gives them, and behind the 128 bytes that code may use there.
 * A thread that left for a call with the call alone has not said where its stack pointer is.
 */
static void say_stacks(void)
{
	unsigned long threads = 0, unknown = 0, below = 0, all = 0;
	int number = 1;

	for (;; number++) {
		struct task_struct *task = NULL;
		struct vm_area_struct *vma;
		struct anon_vma_name *name;
		unsigned long at, sp;
		struct mm_struct *mm;
		struct pid *pid;

		rcu_read_lock();
		pid = find_ge_pid(number, &init_pid_ns);
		if (pid) {
			number = pid_nr(pid);
			task = get_pid_task(pid, PIDTYPE_PID);
		}
		rcu_read_unlock();
		if (!pid)
			break;
		if (!task)
			continue;
		mm = READ_ONCE(task->on_rq) ? NULL : get_task_mm(task);
		if (mm) {
			sp = KSTK_ESP(task);
			mmap_read_lock(mm);
			vma = READ_ONCE(task->thread.whole) ? vma_lookup(mm, sp) : NULL;
			name = vma && !vma->vm_file ? anon_vma_name(vma) : NULL;
			if (name && strstarts(name->name, "stack_and_tls")) {
				threads++;
				for (at = vma->vm_start; at < vma->vm_end; at += PAGE_SIZE) {
					if (!hosted_page_number(mm, at))
						continue;
					all++;
					below += at + PAGE_SIZE <= sp - 128;
				}
			} else {
				unknown++;
			}
			mmap_read_unlock(mm);
			mmput_async(mm);
		}
		put_task_struct(task);
		cond_resched();
	}
	pr_info("resident: stacks of %lu sleeping threads of programs: %lu KiB, %lu KiB of them below the stack pointers; %lu more threads have another stack or did not say where\n",
		threads, KIB(all), KIB(below), unknown);
}

/* What there is much of, and what one of it takes: slabs and the per-CPU areas are mostly for these. */
static void say_counts(void)
{
	struct mem_cgroup *group = NULL;
	unsigned long groups = 0;

	/* Those that ended and are still held by something are in it too. */
	while ((group = mem_cgroup_iter(NULL, group, NULL)))
		groups++;
	pr_info("resident: %d threads with a record of %zu bytes; %lu cgroups that count memory%s\n", nr_threads,
		sizeof(struct task_struct), groups, mem_cgroup_kmem_disabled() ? ", not the kernel's own" : "");
	pr_info("resident: records of pages of files of the host: %lu KiB there\n", places_records() >> 10);
}

/* The kernel's own threads by what they are for, as each has a record, a stack and its signals like any other. */
static void say_threads(void)
{
	unsigned int bound = 0, rescuers = 0, workers = 0, others = 0;
	struct task_struct *task;

	rcu_read_lock();
	for_each_process(task) {
		if (!(task->flags & PF_KTHREAD))
			continue;
		if (strstarts(task->comm, "kworker/R-"))
			rescuers++;
		else if (task->flags & PF_WQ_WORKER)
			workers++;
		else if (kthread_is_per_cpu(task))
			bound++;
		else
			others++;
	}
	rcu_read_unlock();
	pr_info("resident: the kernel's own threads: %u of one processor each, %u that wait for a queue without memory, %u that work for queues, %u others\n",
		bound, rescuers, workers, others);
}

/* What is worth a line of its own among the files of sysfs and of the cgroups, and how deep such lines go. */
#define MANY_FILES	300
#define DEEPEST		5

static struct kernfs_node *next_file(const struct kernfs_node *top, struct kernfs_node *at)
{
	struct rb_node *next = kernfs_type(at) == KERNFS_DIR ? rb_first(&at->dir.children) : NULL;

	while (!next) {
		if (at == top)
			return NULL;
		next = rb_next(&at->rb);
		if (!next)
			at = kernfs_parent(at);
	}
	return rb_entry(next, struct kernfs_node, rb);
}

/* The files in a folder and below it, and the same for each folder in it that has many. */
static void say_files(const char *of, struct kernfs_node *folder, int depth)
{
	unsigned long count = 0;
	struct kernfs_node *at;
	struct rb_node *next;
	char path[96];

	for (at = folder; at; at = next_file(folder, at))
		count++;
	if (count < MANY_FILES)
		return;
	kernfs_path(folder, path, sizeof(path));
	pr_info("resident: %6lu files and folders of %s in %s\n", count, of, path);
	if (depth == DEEPEST)
		return;
	for (next = rb_first(&folder->dir.children); next; next = rb_next(next)) {
		at = rb_entry(next, struct kernfs_node, rb);
		if (kernfs_type(at) == KERNFS_DIR)
			say_files(of, at, depth + 1);
	}
}

static void say_all_files(const char *of, struct kernfs_root *root)
{
	down_read(&root->kernfs_rwsem);
	say_files(of, root->kn, 0);
	up_read(&root->kernfs_rwsem);
}

static void say(struct work_struct *work)
{
	struct resident *it = kvzalloc(sizeof(*it), GFP_KERNEL);

	if (!it)
		return;
	it->pages = PFN_DOWN(hosted_host->memory_size);
	it->asked = it->piece = it->record = ULONG_MAX;
	it->mapped = kvcalloc(BITS_TO_LONGS(it->pages), sizeof(long), GFP_KERNEL);
	it->there = kmalloc(pageblock_nr_pages, GFP_KERNEL);
	if (it->mapped && it->there) {
		look(it);
		say_uses(it);
		say_names(it);
		say_tables();
		say_counts();
		say_stacks();
		say_threads();
		say_all_files("sysfs", kernfs_root(kernel_kobj->sd));
		say_all_files("the cgroups", cgrp_dfl_root.kf_root);
		say_pieces(it);
		say_records(it);
		say_sites();
	}
	kfree(it->there);
	kvfree(it->mapped);
	kvfree(it);
}
static DECLARE_WORK(say_work, say);

void hosted_resident_say(void)
{
	schedule_work(&say_work);
}
