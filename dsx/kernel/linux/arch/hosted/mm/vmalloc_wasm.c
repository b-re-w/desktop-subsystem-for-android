// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * vmalloc and vmap where the kernel is WebAssembly.
 *
 * A module's memory is one run of bytes, and no address in it can be made to show another part of
 * it. So what vmalloc gives is pages that follow one another in memory, straight from the page
 * allocator, and only as many as were asked for. It fails where other hosts' kernels would find
 * scattered pages, which a caller has to expect of it anyway. vmap can show pages that follow one
 * another already and refuses others, as it does when it runs out of addresses.
 *
 * This takes the place of mm/vmalloc.c, whose work is tables no processor reads here
 * (dsx/kernel/linux/wasm/).
 */

#include <linux/bug.h>
#include <linux/delay.h>
#include <linux/export.h>
#include <linux/gfp.h>
#include <linux/init.h>
#include <linux/io.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/notifier.h>
#include <linux/overflow.h>
#include <linux/proc_fs.h>
#include <linux/rbtree.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/spinlock.h>
#include <linux/string.h>
#include <linux/uio.h>
#include <linux/vmalloc.h>

#include <asm/tlbflush.h>

#include "../../../mm/internal.h"

/* What was given out, by address. Two areas may show the same pages, and then have one address. */
struct area {
	struct rb_node node;
	struct vm_struct vm;
};

static DEFINE_SPINLOCK(areas_lock);
static struct rb_root areas = RB_ROOT;
static atomic_long_t pages_given = ATOMIC_LONG_INIT(0);

static void insert(struct area *area)
{
	struct rb_node **link = &areas.rb_node, *parent = NULL;
	unsigned long flags;

	spin_lock_irqsave(&areas_lock, flags);
	while (*link) {
		parent = *link;
		if (area->vm.addr < rb_entry(parent, struct area, node)->vm.addr)
			link = &parent->rb_left;
		else
			link = &parent->rb_right;
	}
	rb_link_node(&area->node, parent, link);
	rb_insert_color(&area->node, &areas);
	spin_unlock_irqrestore(&areas_lock, flags);
}

/* The last area that begins at or before `address`, if the address is in it. */
static struct area *find(const void *address)
{
	struct rb_node *node = areas.rb_node;
	struct area *found = NULL;

	lockdep_assert_held(&areas_lock);
	while (node) {
		struct area *area = rb_entry(node, struct area, node);

		if (address < area->vm.addr) {
			node = node->rb_left;
		} else {
			found = area;
			node = node->rb_right;
		}
	}
	if (found && address < found->vm.addr + ((unsigned long)found->vm.nr_pages << PAGE_SHIFT))
		return found;
	return NULL;
}

/* Takes the area that begins at `address` out, one that `kind` (VM_ALLOC or VM_MAP) made. */
static struct area *take(const void *address, unsigned long kind)
{
	struct rb_node *node;
	struct area *area;
	unsigned long flags;

	spin_lock_irqsave(&areas_lock, flags);
	for (area = find(address); area; area = node ? rb_entry(node, struct area, node) : NULL) {
		if (area->vm.addr != address) {
			area = NULL;
			break;
		}
		if (area->vm.flags & kind) {
			rb_erase(&area->node, &areas);
			break;
		}
		node = rb_prev(&area->node);
	}
	spin_unlock_irqrestore(&areas_lock, flags);
	return area;
}

static struct area *make(void *address, unsigned int pages, unsigned long flags,
			 unsigned long size, gfp_t gfp, const void *caller)
{
	struct area *area = kzalloc(sizeof(*area), gfp & (GFP_RECLAIM_MASK | __GFP_NOWARN));

	if (!area)
		return NULL;
	area->vm.addr = address;
	area->vm.nr_pages = pages;
	area->vm.flags = flags;
	/* Everybody takes a page off for the guard that others' areas end with. */
	area->vm.size = ((unsigned long)pages + 1) << PAGE_SHIFT;
	area->vm.requested_size = size;
	area->vm.phys_addr = 0;
	area->vm.caller = caller;
	insert(area);
	return area;
}

/* Pages that follow one another, each of its own, so that a program can be given one of them. */
static struct page *take_pages(unsigned int pages, unsigned int order, gfp_t gfp, int node)
{
	struct page *page;
	unsigned int i;

	gfp &= ~(__GFP_COMP | __GFP_HIGHMEM | __GFP_ZERO);
	if (gfp & __GFP_NOFAIL) {
		/* Asked again after a rest, as mm/vmalloc.c does: nothing tells of pages side by side. */
		while (!(page = alloc_pages_node(node, (gfp & ~__GFP_NOFAIL) | __GFP_NOWARN,
						 order)))
			fsleep(USEC_PER_MSEC);
	} else {
		if (order && !(gfp & __GFP_NORETRY))
			gfp |= __GFP_RETRY_MAYFAIL;
		page = alloc_pages_node(node, gfp, order);
	}
	if (!page)
		return NULL;
	split_page(page, order);
	for (i = pages; i < 1U << order; i++)
		__free_page(page + i);
	return page;
}

static void put_pages(void *address, unsigned int pages)
{
	struct page *page = virt_to_page(address);
	unsigned int i;

	for (i = 0; i < pages; i++)
		__free_page(page + i);
}

void *__vmalloc_node_range_noprof(unsigned long size, unsigned long align, unsigned long start,
				  unsigned long end, gfp_t gfp, pgprot_t prot,
				  unsigned long vm_flags, int node, const void *caller)
{
	unsigned long pages = PAGE_ALIGN(size) >> PAGE_SHIFT;
	unsigned int order = get_order(max(size, align));
	struct page *page;
	void *address;

	if (WARN_ON_ONCE(!size))
		return NULL;
	if (order > MAX_PAGE_ORDER) {
		if (!(gfp & __GFP_NOWARN))
			pr_warn("vmalloc: %lu bytes are more than can follow one another\n", size);
		return NULL;
	}
	page = take_pages(pages, order, gfp, node);
	if (!page)
		return NULL;
	address = page_address(page);
	if (!make(address, pages, VM_ALLOC | vm_flags, size, gfp, caller)) {
		put_pages(address, pages);
		return NULL;
	}
	atomic_long_add(pages, &pages_given);
	if (want_init_on_alloc(gfp))
		memset(address, 0, pages << PAGE_SHIFT);
	return address;
}

void *__vmalloc_node_noprof(unsigned long size, unsigned long align, gfp_t gfp, int node,
			    const void *caller)
{
	return __vmalloc_node_range_noprof(size, align, 0, 0, gfp, PAGE_KERNEL, 0, node, caller);
}

#define GIVE(size, gfp, flags, node)						\
	__vmalloc_node_range_noprof(size, 1, 0, 0, gfp, PAGE_KERNEL, flags, node, NULL)

void *__vmalloc_noprof(unsigned long size, gfp_t gfp)
{
	return GIVE(size, gfp, 0, NUMA_NO_NODE);
}

void *vmalloc_noprof(unsigned long size)
{
	return GIVE(size, GFP_KERNEL, 0, NUMA_NO_NODE);
}

void *vmalloc_huge_node_noprof(unsigned long size, gfp_t gfp, int node)
{
	return GIVE(size, gfp, 0, node);
}

void *vzalloc_noprof(unsigned long size)
{
	return GIVE(size, GFP_KERNEL | __GFP_ZERO, 0, NUMA_NO_NODE);
}

void *vmalloc_user_noprof(unsigned long size)
{
	return GIVE(size, GFP_KERNEL | __GFP_ZERO, VM_USERMAP, NUMA_NO_NODE);
}

void *vmalloc_node_noprof(unsigned long size, int node)
{
	return GIVE(size, GFP_KERNEL, 0, node);
}

void *vzalloc_node_noprof(unsigned long size, int node)
{
	return GIVE(size, GFP_KERNEL | __GFP_ZERO, 0, node);
}

void *vmalloc_32_noprof(unsigned long size)
{
	return GIVE(size, GFP_KERNEL, 0, NUMA_NO_NODE);
}

void *vmalloc_32_user_noprof(unsigned long size)
{
	return GIVE(size, GFP_KERNEL | __GFP_ZERO, VM_USERMAP, NUMA_NO_NODE);
}

void *vrealloc_node_align_noprof(const void *old, size_t size, unsigned long align, gfp_t gfp,
				 int node)
{
	struct vm_struct *vm;
	size_t had = 0, room = 0;
	void *new;

	if (!size) {
		vfree(old);
		return NULL;
	}
	if (old) {
		vm = find_vm_area(old);
		if (WARN(!vm, "vrealloc of an address that vmalloc did not give\n"))
			return NULL;
		had = vm->requested_size;
		room = (size_t)vm->nr_pages << PAGE_SHIFT;
	}
	if (size <= room && IS_ALIGNED((unsigned long)old, align)) {
		if (want_init_on_alloc(gfp) && size > had)
			memset((void *)old + had, 0, size - had);
		vm->requested_size = size;
		return (void *)old;
	}
	new = __vmalloc_node_noprof(size, align, gfp, node, NULL);
	if (!new)
		return NULL;
	if (old) {
		memcpy(new, old, min(had, size));
		vfree(old);
	}
	return new;
}

/* Nothing sleeps here, so it may be called where anything may. */
void vfree(const void *address)
{
	struct area *area;

	if (!address)
		return;
	area = take(address, VM_ALLOC | VM_MAP_PUT_PAGES);
	if (WARN(!area, "vfree of an address that vmalloc did not give (%p)\n", address))
		return;
	put_pages(area->vm.addr, area->vm.nr_pages);
	if (area->vm.flags & VM_ALLOC)
		atomic_long_sub(area->vm.nr_pages, &pages_given);
	/* vmap()'s pages, which it was told to put back, with the list of them. */
	kvfree(area->vm.pages);
	kfree(area);
}

void vfree_atomic(const void *address)
{
	vfree(address);
}

static bool follow_one_another(struct page **pages, unsigned int count)
{
	unsigned int i;

	for (i = 1; i < count; i++)
		if (page_to_pfn(pages[i]) != page_to_pfn(pages[0]) + i)
			return false;
	return true;
}

void *vmap(struct page **pages, unsigned int count, unsigned long flags, pgprot_t prot)
{
	struct area *area;

	if (!count || !follow_one_another(pages, count))
		return NULL;
	area = make(page_address(pages[0]), count, flags | VM_MAP, (unsigned long)count << PAGE_SHIFT,
		    GFP_KERNEL, NULL);
	if (!area)
		return NULL;
	if (flags & VM_MAP_PUT_PAGES)
		area->vm.pages = pages;
	return area->vm.addr;
}

void vunmap(const void *address)
{
	struct area *area;

	if (!address)
		return;
	area = take(address, VM_MAP);
	if (!WARN(!area, "vunmap of an address that vmap did not give (%p)\n", address))
		kfree(area);
}

void *vmap_pfn(unsigned long *pfns, unsigned int count, pgprot_t prot)
{
	return NULL;
}

void *vm_map_ram(struct page **pages, unsigned int count, int node)
{
	return count && follow_one_another(pages, count) ? page_address(pages[0]) : NULL;
}

void vm_unmap_ram(const void *address, unsigned int count)
{
}

void vm_unmap_aliases(void)
{
}

/* Addresses with no memory behind them, for somebody to map something at: there are none. */
struct vm_struct *__get_vm_area_caller(unsigned long size, unsigned long flags, unsigned long start,
				       unsigned long end, const void *caller)
{
	return NULL;
}

struct vm_struct *get_vm_area_caller(unsigned long size, unsigned long flags, const void *caller)
{
	return NULL;
}

struct vm_struct *get_vm_area(unsigned long size, unsigned long flags)
{
	return NULL;
}

/* So nobody has any to map at, to give back, or to take away. */
void free_vm_area(struct vm_struct *vm)
{
	BUG();
}

struct vm_struct *remove_vm_area(const void *address)
{
	return NULL;
}

int vm_area_map_pages(struct vm_struct *vm, unsigned long start, unsigned long end,
		      struct page **pages)
{
	return -EINVAL;
}

void vm_area_unmap_pages(struct vm_struct *vm, unsigned long start, unsigned long end)
{
}

/* The trace asks it of an address from get_vm_area(), which gives none. */
int vmap_page_range(unsigned long address, unsigned long end, phys_addr_t phys, pgprot_t prot)
{
	return -EINVAL;
}

int vmap_pages_range(unsigned long address, unsigned long end, pgprot_t prot,
		     struct page **pages, unsigned int page_shift)
{
	return -EINVAL;
}

void vunmap_range(unsigned long address, unsigned long end)
{
}

struct vm_struct *find_vm_area(const void *address)
{
	struct area *area;
	unsigned long flags;

	spin_lock_irqsave(&areas_lock, flags);
	area = find(address);
	spin_unlock_irqrestore(&areas_lock, flags);
	return area ? &area->vm : NULL;
}

bool is_vmalloc_addr(const void *address)
{
	return find_vm_area(address);
}

int is_vmalloc_or_module_addr(const void *address)
{
	return is_vmalloc_addr(address);
}

struct page *vmalloc_to_page(const void *address)
{
	return virt_addr_valid(address) ? virt_to_page(address) : NULL;
}

unsigned long vmalloc_to_pfn(const void *address)
{
	return virt_to_pfn(address);
}

unsigned long vmalloc_nr_pages(void)
{
	return atomic_long_read(&pages_given);
}

/* An allocation that finds no memory asks these for some. vmalloc keeps none back. */
int register_vmap_purge_notifier(struct notifier_block *block)
{
	return 0;
}

int unregister_vmap_purge_notifier(struct notifier_block *block)
{
	return 0;
}

int remap_vmalloc_range_partial(struct vm_area_struct *vma, unsigned long to, void *address,
				unsigned long pgoff, unsigned long size)
{
	struct vm_struct *vm;
	unsigned long offset;

	if (check_shl_overflow(pgoff, PAGE_SHIFT, &offset))
		return -EINVAL;
	size = PAGE_ALIGN(size);
	if (!PAGE_ALIGNED(to) || !PAGE_ALIGNED(address))
		return -EINVAL;
	vm = find_vm_area(address);
	if (!vm || !(vm->flags & (VM_USERMAP | VM_DMA_COHERENT)))
		return -EINVAL;
	if (check_add_overflow(size, offset, &offset) || offset > get_vm_area_size(vm))
		return -EINVAL;
	address += pgoff << PAGE_SHIFT;
	for (; size; size -= PAGE_SIZE, to += PAGE_SIZE, address += PAGE_SIZE) {
		int error = vm_insert_page(vma, to, vmalloc_to_page(address));

		if (error)
			return error;
	}
	vm_flags_set(vma, VM_DONTEXPAND | VM_DONTDUMP);
	return 0;
}

int remap_vmalloc_range(struct vm_area_struct *vma, void *address, unsigned long pgoff)
{
	return remap_vmalloc_range_partial(vma, vma->vm_start, address, pgoff,
					   vma->vm_end - vma->vm_start);
}

long vread_iter(struct iov_iter *iter, const char *address, size_t count)
{
	return copy_to_iter(address, count, iter);
}

#ifdef CONFIG_PRINTK
bool vmalloc_dump_obj(void *object)
{
	struct vm_struct *vm = find_vm_area(object);

	if (!vm)
		return false;
	pr_cont(" %u-page vmalloc region starting at %px\n", vm->nr_pages, vm->addr);
	return true;
}
#endif

/* No table says where the kernel's memory is, so none has to be told of a change. */
void flush_tlb_kernel_range(unsigned long start, unsigned long end)
{
}

void flush_cache_vmap(unsigned long start, unsigned long end)
{
}

void __init vmalloc_init(void)
{
}

#ifdef CONFIG_PROC_FS
/* /proc/vmallocinfo, which a guest's tools add up. */
static int areas_show(struct seq_file *file, void *unused)
{
	struct rb_node *node;
	unsigned long flags;

	spin_lock_irqsave(&areas_lock, flags);
	for (node = rb_first(&areas); node; node = rb_next(node)) {
		const struct vm_struct *vm = &rb_entry(node, struct area, node)->vm;

		seq_printf(file, "0x%pK-0x%pK %7ld pages=%u %s\n", vm->addr, vm->addr + vm->size,
			   vm->size, vm->nr_pages, vm->flags & VM_ALLOC ? "vmalloc" : "vmap");
	}
	spin_unlock_irqrestore(&areas_lock, flags);
	return 0;
}

static int __init areas_init(void)
{
	proc_create_single("vmallocinfo", 0400, NULL, areas_show);
	return 0;
}
module_init(areas_init);
#endif
