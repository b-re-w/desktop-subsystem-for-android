// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The pages that a program's linker writes to as it starts.
 *
 * A program or a library that can be anywhere in memory has a table of the places where it holds addresses. Its
 * linker goes through the table and writes them, each into the program's own page of the file. The first write to a
 * page is a fault that copies it, and each costs a way out of the compartment and back. Docker's client has 740 such
 * pages, and hardly one lies behind the one before.
 *
 * The table says which pages are next, so nothing has to be guessed. The kernel reads it where the program has it
 * mapped, as the program could, and copies the next pages with the one that was written to. It does so only while the
 * writes come as the table has them, so whoever maps such a file and does something else with it has a page copied
 * where it writes and nowhere else. A linker that stops in the middle leaves at most HOSTED_LINKS_MOST pages
 * copied that it would have written to.
 *
 * What the table says is the program's word. It decides only which of the program's own pages are copied before it
 * writes there, each by the memory manager's own fault, with its rights and its counting.
 *
 * Two kinds of tables are known: one entry of 24 bytes for each place (DT_RELA), and words with a bit for each place
 * (DT_RELR). A linker goes through the second one first, and one that does it the other way round is followed too.
 * Android had the second one before it had a number of its own, and what still has to run there says it by the older
 * number (DT_ANDROID_RELR): the words are the same.
 */

#include <linux/atomic.h>
#include <linux/bitops.h>
#include <linux/elf.h>
#include <linux/mm.h>
#include <linux/overflow.h>
#include <linux/printk.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/uaccess.h>
#include <linux/userfaultfd_k.h>

#include <asm/door.h>
#include <asm/host.h>
#include <asm/inside.h>
#include <asm/links.h>
#include <asm/processor.h>
#include <asm/tlbflush.h>
#include <asm/walks.h>

/* The most pages that come with one, after a few writes that were as the table says. */
#define HOSTED_LINKS_MOST	32
/* As many places of a table are looked at for one fault. */
#define PLACES_MOST		16384
/* And as many parts of it are read, whatever they hold. */
#define READS_MOST		1024
/* As many parts of a file are looked at for where it begins in memory, and headers and tags in it. */
#define PARTS_MOST		16
#define TAGS_MOST		64
/* No table is as long. */
#define TABLE_MOST		SZ_256M

#ifndef DT_RELRSZ
#define DT_RELRSZ	35
#define DT_RELR		36
#endif
#define DT_ANDROID_RELR		0x6fffe000
#define DT_ANDROID_RELRSZ	0x6fffe001

/* Where the linker is in a table: what is before was written, as far as is known. */
struct place {
	/* The address of the next entry, and the end of the table: 0 and 0 for no table. */
	unsigned long at, end;
	/* DT_RELR: the places that are left of the word before that, a bit for each, and where the first one is. */
	unsigned long bits, first;
	/* Whether that word had bits, which stand for 63 places. */
	bool had_bits;
};

enum { PACKED, PLAIN, TABLES };

struct hosted_links {
	spinlock_t lock;
	/*
	 * Under the lock from here on, though the first three are looked at without. The program or library that is
	 * written to now, from where to where it is in memory.
	 */
	unsigned long low, high;
	/* Which file that is, for no more than to tell another one from it. */
	const struct inode *inode;
	/* What is added to an address in the file for where it is. */
	unsigned long moved;
	struct place tables[TABLES];
	/* How many writes were as the tables say. */
	unsigned int followed;
	/* Something of it went from the program's memory since: what is there now may be another file, or the same anew. */
	bool gone;
};

/* Pages that came with another one, and with how many. */
static atomic_long_t came = ATOMIC_LONG_INIT(0), faults = ATOMIC_LONG_INIT(0);

/* A part of a table, as the program has it. */
struct part {
	unsigned long from, to;
	/* How many were read for this fault. */
	unsigned int count;
	u64 words[48];
};

/* Whether `count` bytes of the program's at `address` could be read without waiting. */
static bool reads(void *to, unsigned long address, size_t count)
{
	return !copy_from_user_nofault(to, (const void __user *)address, count);
}

/* The word at `address` of the program's, by way of `part`. */
static bool word_at(struct part *part, unsigned long address, u64 *word)
{
	if (address < part->from || address + sizeof(*word) > part->to) {
		/* No further than the page, since the next one may not be there. */
		unsigned long count = min(sizeof(part->words), PAGE_SIZE - offset_in_page(address));

		part->from = 0;
		part->to = 0;
		if (part->count++ >= READS_MOST || !IS_ALIGNED(address, sizeof(*word)) ||
		    !reads(part->words, address, count))
			return false;
		part->from = address;
		part->to = address + count;
	}
	*word = part->words[(address - part->from) / sizeof(*word)];
	return true;
}

/* The next address that the table has written, and `place` behind it. False at the end, or where it is not there. */
static bool next(const struct hosted_links *links, struct place *place, bool packed, struct part *part,
		 unsigned long *address)
{
	u64 word, kind;

	while (!packed) {
		if (place->at >= place->end || !word_at(part, place->at, &word) ||
		    !word_at(part, place->at + sizeof(word), &kind))
			return false;
		place->at += sizeof(Elf64_Rela);
		*address = links->moved + word;
		/* One that says nothing is there for its room alone. */
		if (ELF64_R_TYPE(kind))
			return true;
	}
	for (;;) {
		if (place->bits) {
			*address = place->first + __ffs(place->bits) * sizeof(word);
			place->bits &= place->bits - 1;
			return true;
		}
		if (place->at >= place->end || !word_at(part, place->at, &word))
			return false;
		place->at += sizeof(word);
		if (place->had_bits)
			place->first += (BITS_PER_LONG - 1) * sizeof(word);
		place->had_bits = word & 1;
		if (!place->had_bits) {
			*address = links->moved + word;
			place->first = *address + sizeof(word);
			return true;
		}
		place->bits = word >> 1;
	}
}

/* Whether the program has a page of its own at `address`, and not the file's or none. */
static bool is_copied(struct mm_struct *mm, unsigned long address)
{
	unsigned long number = hosted_page_number(mm, address);

	return number && number < hosted_host->memory_size >> PAGE_SHIFT && PageAnon(pfn_to_page(number));
}

/* A part of a file in memory that a program writes for itself, and of whose touches nobody else hears. */
static bool is_own(struct vm_area_struct *vma)
{
	return vma->vm_file && (vma->vm_flags & (VM_WRITE | VM_SHARED)) == VM_WRITE &&
	       !(vma->vm_flags & VM_PFNMAP) && !userfaultfd_armed(vma);
}

/* Where the file that `vma` has a part of begins in memory, or 0. */
static unsigned long begins(struct vm_area_struct *vma)
{
	const struct file *file = vma->vm_file;
	VMA_ITERATOR(parts, vma->vm_mm, vma->vm_start);
	unsigned int count;

	for (count = 0; vma && count < PARTS_MOST; count++, vma = vma_prev(&parts)) {
		if (!vma->vm_file || file_inode(vma->vm_file) != file_inode(file))
			return 0;
		if (!vma->vm_pgoff)
			return vma->vm_start;
	}
	return 0;
}

/* The table of `length` bytes at `at`, as the file or its linker has the address, if it is one of the program's. */
static struct place table(const struct hosted_links *links, unsigned long at, unsigned long length,
			  unsigned long entry)
{
	/* Some linkers write in the file's own tags where things are, and others leave them. */
	unsigned long from = at < links->low ? at + links->moved : at;

	if (!at || !length || length > TABLE_MOST || length % entry || !IS_ALIGNED(from, sizeof(u64)) ||
	    from < links->low || from > links->high || length > links->high - from)
		return (struct place){};
	return (struct place){ .at = from, .end = from + length };
}

/* What the tags at `at`, `count` at the most, say of the tables. */
static void tables(struct hosted_links *links, unsigned long at, unsigned long count)
{
	unsigned long packed = 0, packed_length = 0, plain = 0, plain_length = 0;

	for (; count; count--, at += sizeof(Elf64_Dyn)) {
		Elf64_Dyn tag;

		if (!reads(&tag, at, sizeof(tag)))
			return;
		if (tag.d_tag == DT_NULL)
			break;
		if (tag.d_tag == DT_RELR || tag.d_tag == DT_ANDROID_RELR)
			packed = tag.d_un.d_ptr;
		else if (tag.d_tag == DT_RELRSZ || tag.d_tag == DT_ANDROID_RELRSZ)
			packed_length = tag.d_un.d_val;
		else if (tag.d_tag == DT_RELA)
			plain = tag.d_un.d_ptr;
		else if (tag.d_tag == DT_RELASZ)
			plain_length = tag.d_un.d_val;
	}
	links->tables[PACKED] = table(links, packed, packed_length, sizeof(u64));
	links->tables[PLAIN] = table(links, plain, plain_length, sizeof(Elf64_Rela));
}

/*
 * Another program or library is written to, which begins at `low`, or is not known to if that is 0: looks for its
 * tables. What is no such file, or cannot be read now, has none. With the lock.
 */
static void begin(struct hosted_links *links, struct vm_area_struct *vma, unsigned long low)
{
	unsigned long tags = 0, count = 0, first = ULONG_MAX, end = 0;
	Elf64_Ehdr head;
	unsigned int at;

	/* First: what goes from here on is told of again. */
	WRITE_ONCE(links->gone, false);
	WRITE_ONCE(links->low, low ?: vma->vm_start);
	WRITE_ONCE(links->high, vma->vm_end);
	WRITE_ONCE(links->inode, file_inode(vma->vm_file));
	memset(links->tables, 0, sizeof(links->tables));
	links->moved = 0;
	links->followed = 0;
	if (!low || !reads(&head, low, sizeof(head)) || memcmp(head.e_ident, ELFMAG, SELFMAG) ||
	    head.e_ident[EI_CLASS] != ELFCLASS64 || head.e_phentsize != sizeof(Elf64_Phdr) ||
	    head.e_phnum > PARTS_MOST || head.e_phoff > PAGE_SIZE)
		return;
	for (at = 0; at < head.e_phnum; at++) {
		unsigned long ends;
		Elf64_Phdr part;

		if (!reads(&part, low + head.e_phoff + at * sizeof(part), sizeof(part)))
			return;
		if (part.p_type == PT_DYNAMIC) {
			tags = part.p_vaddr;
			count = min(part.p_memsz / sizeof(Elf64_Dyn), (u64)TAGS_MOST);
		}
		if (part.p_type != PT_LOAD)
			continue;
		if (check_add_overflow(part.p_vaddr, part.p_memsz, &ends))
			return;
		first = min(first, part.p_vaddr & PAGE_MASK);
		end = max(end, ends);
	}
	/* The file's first byte is where its first part has it. */
	if (!count || end <= first || end - first > TASK_SIZE - low || tags < first || tags >= end)
		return;
	links->moved = low - first;
	WRITE_ONCE(links->high, max(links->high, low + (end - first)));
	tables(links, tags + links->moved, count);
}

/*
 * Whether the write to `page` is the next one to a page that the program has none of its own for yet, as the table at
 * `place` has it, which is behind it then. Otherwise the place stays.
 */
static bool follows(const struct hosted_links *links, struct place *place, bool packed, struct part *part,
		    unsigned long page, struct mm_struct *mm)
{
	struct place now = *place;
	unsigned long address, last = 0;
	unsigned int count;

	for (count = 0; count < PLACES_MOST && next(links, &now, packed, part, &address); count++) {
		address &= PAGE_MASK;
		if (address == page) {
			*place = now;
			return true;
		}
		if (address == last)
			continue;
		if (!is_copied(mm, address))
			return false;
		last = address;
		/* What is before here was written. */
		*place = now;
	}
	return false;
}

/* The next pages that the table has written and the program has none of its own for, `most` at the most. */
static unsigned int ahead(const struct hosted_links *links, struct place *place, bool packed, struct part *part,
			  struct mm_struct *mm, unsigned long *pages, unsigned int most)
{
	unsigned long address, last = 0;
	unsigned int count, found = 0, at;

	for (count = 0; count < PLACES_MOST; count++) {
		struct place before = *place;

		if (!next(links, place, packed, part, &address)) {
			*place = before;
			break;
		}
		address &= PAGE_MASK;
		if (address == last)
			continue;
		last = address;
		for (at = 0; at < found && pages[at] != address; at++)
			;
		if (at < found || address < links->low || address >= links->high || is_copied(mm, address))
			continue;
		if (found == most) {
			*place = before;
			break;
		}
		pages[found++] = address;
	}
	return found;
}

/* Copies the `count` pages, each as the memory manager does when the program writes there. How many came. */
static unsigned int copies(struct vm_area_struct *vma, const unsigned long *pages, unsigned int count)
{
	struct hosted_mapped *before = current->thread.mapped;
	struct mm_struct *mm = vma->vm_mm;
	unsigned int at;

	count = hosted_group_allows(mm, count);
	for (at = 0; at < count && !fatal_signal_pending(current); at++) {
		struct hosted_mapped mapped = { .start = ULONG_MAX };
		struct thread_struct *thread = &current->thread;
		unsigned long page = pages[at];
		vm_fault_t fault;
		bool inside;

		if (page < vma->vm_start || page >= vma->vm_end)
			vma = vma_lookup(mm, page);
		if (!vma || !is_own(vma))
			break;
		/* As hosted_user_fault() has the program's own process copy one. Else it is the kernel's to do. */
		inside = hosted_is_inside() && hosted_space_copies(vma, page);
		if (!inside)
			hosted_go_outside();
		thread->fills_pages = inside;
		thread->copies_file = inside;
		thread->touched = page;
		/* The host is told of it with the lock of the table free, as of the page of a fault. */
		thread->mapped = &mapped;
		fault = handle_mm_fault(vma, page, FAULT_FLAG_WRITE | FAULT_FLAG_USER, NULL);
		thread->mapped = before;
		thread->fills_pages = false;
		thread->copies_file = false;
		thread->filled = 0;
		thread->touched = 0;
		hosted_space_mapped(mm, &mapped);
		if (fault & VM_FAULT_ERROR)
			break;
	}
	return at;
}

/*
 * The pages to copy with `page`, which was written to, if a table has that one next. Both tables are asked. With the
 * lock.
 */
static unsigned int more(struct hosted_links *links, struct part *part, unsigned long page, struct mm_struct *mm,
			 unsigned long *pages)
{
	int which;

	for (which = 0; which < TABLES; which++) {
		struct place *place = &links->tables[which];
		bool packed = which == PACKED;

		if ((place->at >= place->end && !place->bits) || !follows(links, place, packed, part, page, mm))
			continue;
		/* Four pages, then twice as many each time. */
		return ahead(links, place, packed, part, mm, pages,
			     min(4U << min(links->followed++, 3U), HOSTED_LINKS_MOST));
	}
	return 0;
}

/* Whether `page` is one of what is written to now. */
static bool is_there(const struct hosted_links *links, const struct vm_area_struct *vma, unsigned long page)
{
	return !READ_ONCE(links->gone) && page >= READ_ONCE(links->low) && page < READ_ONCE(links->high) &&
	       READ_ONCE(links->inode) == file_inode(vma->vm_file);
}

static struct hosted_links *links_of(struct mm_struct *mm)
{
	struct hosted_links *links = READ_ONCE(mm->context.links), *made;

	if (links)
		return links;
	made = kzalloc(sizeof(*made), GFP_KERNEL | __GFP_NOWARN);
	if (!made)
		return NULL;
	spin_lock_init(&made->lock);
	links = cmpxchg(&mm->context.links, NULL, made);
	if (!links)
		return made;
	kfree(made);
	return links;
}

void hosted_links_end(struct mm_struct *mm)
{
	kfree(mm->context.links);
	mm->context.links = NULL;
}

/*
 * No lock is taken, as the caller may have that of a table. Whoever unmaps something has the address space for itself,
 * so no write is looked at meanwhile. Where only the pages go, a write beside that has a page copied less or more.
 */
void hosted_links_gone(struct mm_struct *mm, unsigned long start, unsigned long end)
{
	struct hosted_links *links = READ_ONCE(mm->context.links);

	if (links && start < READ_ONCE(links->high) && end > READ_ONCE(links->low))
		WRITE_ONCE(links->gone, true);
}

void hosted_links_written(struct vm_area_struct *vma, unsigned long address)
{
	unsigned long page = address & PAGE_MASK, pages[HOSTED_LINKS_MOST], low = 0;
	struct mm_struct *mm = vma->vm_mm;
	struct part part = {};
	struct hosted_links *links;
	unsigned int found = 0;
	bool looked;

	if (mm != current->mm || !is_own(vma))
		return;
	links = links_of(mm);
	if (!links)
		return;
	looked = !is_there(links, vma, page);
	if (looked) {
		low = begins(vma);
		/* A linker read the first page by a call, and may not have touched it where it is in memory. */
		if (low && hosted_page_none(mm, low)) {
			struct vm_area_struct *first = vma_lookup(mm, low);

			if (hosted_is_inside() && hosted_space_cached(first, low) != HOSTED_FILE_DONE)
				hosted_go_outside();
			if ((first->vm_flags & VM_READ) && hosted_page_none(mm, low))
				handle_mm_fault(first, low, FAULT_FLAG_USER, NULL);
		}
	}
	spin_lock(&links->lock);
	/* Another thread may have begun with another one meanwhile. This one's begins with its next write then. */
	if (looked && !is_there(links, vma, page))
		begin(links, vma, low);
	if (is_there(links, vma, page))
		found = more(links, &part, page, mm, pages);
	spin_unlock(&links->lock);
	if (!found)
		return;
	found = copies(vma, pages, found);
	atomic_long_add(found, &came);
	atomic_long_inc(&faults);
}

void hosted_links_say(void)
{
	unsigned long pages = atomic_long_read(&came);

	if (pages)
		pr_info("hosted_links: copied %lu pages that a linker was about to write to, with %lu others\n", pages,
			atomic_long_read(&faults));
}
