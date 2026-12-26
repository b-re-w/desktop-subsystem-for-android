/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's copies from and to a program (x86_64/copyio.c).
 *
 * On a processor a program's memory is at its own addresses while the kernel runs for it. In the
 * host process other things are at those, so each page is found through the program's tables and
 * reached at the direct map, with the lock held that every change of what the program has goes
 * through. The tables say what the program itself may do: a page it cannot write is not written for
 * it either. A page that is in the program's own process stays there, and the host copies.
 *
 * The kernel's own side of a copy may be memory it pages out. The copy holds that lock, so a page
 * fault cannot be answered while it runs: such a page is brought before it is touched, and
 * hosted_try_copy() stops where one went away again.
 *
 * In the program's own compartment the program's memory is there, as the host shows it to the program, and
 * the kernel's code copies as on a processor. What is not there ends that, and the rest goes the way above.
 */
#include <mach/mach_types.h>
#include <mach/mach_vm.h>
#include <mach/vm_param.h>
#include <mach/vm_statistics.h>
#include <kern/misc_protos.h>
#include <kern/simple_lock.h>
#include <kern/startup.h>
#include <kern/task.h>
#include <kern/thread.h>
#include <sys/errno.h>
#include <string.h>
#include <vm/pmap.h>
#include <vm/vm_fault.h>
#include <vm/vm_kern_xnu.h>
#include <vm/vm_map_xnu.h>
#include <i386/machine_routines.h>
#include <i386/pmap_internal.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_copy.h>
#include <hosted/hosted_door.h>
#include <hosted/hosted_owners.h>
#include <hosted/hosted_pages.h>
#include <hosted/hosted_pmap.h>
#include <hosted/hosted_space.h>

/* hosted_entry.s. How many bytes are left when it came to memory that is not there. */
extern vm_size_t hosted_try_copy(void *to, const void *from, vm_size_t length);
extern const char hosted_try_copy_from[], hosted_try_copy_to[];

__startup_func
static void
copies_start(void)
{
	hosted_table->fault_continue((unsigned long)hosted_try_copy_from,
	    (unsigned long)hosted_try_copy_to, (unsigned long)hosted_try_copy_to);
}
STARTUP(EARLY_BOOT, STARTUP_RANK_FIRST, copies_start);

/* A page fault, as kernel_trap() takes one that a copy made. */
static bool
fault(vm_map_t map, vm_map_offset_t va, bool write)
{
	thread_t thread = current_thread();
	const bool before = thread->recover;
	kern_return_t kr;

	/* The memory manager waits for locks. */
	if (!ml_get_interrupts_enabled()) {
		return false;
	}
	thread->recover = true;
	kr = vm_fault(map, vm_map_trunc_page(va, PAGE_MASK),
	    write ? VM_PROT_READ | VM_PROT_WRITE : VM_PROT_READ, FALSE, VM_KERN_MEMORY_NONE,
	    THREAD_UNINT, NULL, 0);
	thread->recover = before;
	return kr == KERN_SUCCESS;
}

/* The entry of an address of the kernel's, or 0. */
static pt_entry_t
kernel_entry(vm_offset_t address)
{
	pt_entry_t *ptep;

	if (address < vm_min_kernel_address || address > vm_max_kernel_address) {
		return 0;
	}
	ptep = pmap_pte(kernel_pmap, address);
	return ptep == NULL ? 0 : os_atomic_load(ptep, acquire);
}

/* Whether the page of an address of the kernel's is there to be used so. */
static bool
kernel_there(vm_offset_t address, bool write)
{
	pt_entry_t entry = kernel_entry(address);

	return (entry & INTEL_PTE_VALID) && (!write || (entry & INTEL_PTE_WRITE));
}

/* Whether the kernel's own side of a copy, which may span two pages, stays until the copy is done. */
static bool
kernel_stays(vm_offset_t address, vm_size_t length)
{
	const pt_entry_t both = INTEL_PTE_VALID | INTEL_PTE_WIRED;

	return (kernel_entry(address) & both) == both &&
	       (kernel_entry(address + length - 1) & both) == both;
}

/* Brings what is not there of the kernel's own memory. With no lock held. */
static bool
kernel_bring(const char *address, vm_size_t length, bool write)
{
	const vm_offset_t end = (vm_offset_t)address + length;

	for (vm_offset_t page = trunc_page((vm_offset_t)address); page < end; page += PAGE_SIZE) {
		if (!kernel_there(page, write) && !fault(kernel_map, page, write)) {
			return false;
		}
	}
	return true;
}

/*
 * Nothing was copied though every page was there. What the host shows of the window may be behind
 * the tables, and is not when this returns true. False when it has been like this once before, and
 * the kernel was given an address that its tables have and the host does not.
 */
static bool
kernel_try_again(const char *address, vm_size_t length, bool write, bool again)
{
	const vm_offset_t start = trunc_page((vm_offset_t)address);
	const vm_offset_t end = (vm_offset_t)address + length;

	for (vm_offset_t page = start; page < end; page += PAGE_SIZE) {
		if (!kernel_there(page, write)) {
			return true;
		}
	}
	hosted_views_follow(start, round_page(end));
	return !again;
}

/*
 * One stretch of a copy, inside a page of the program: `there` is its bytes, and the kernel's are at
 * `kernel`. Returns how many bytes are done.
 */
typedef vm_size_t (*stretch_t)(char *there, char *kernel, vm_size_t length);

static vm_size_t
stretch_in(char *there, char *kernel, vm_size_t length)
{
	return length - hosted_try_copy(kernel, there, length);
}

static vm_size_t
stretch_out(char *there, char *kernel, vm_size_t length)
{
	return length - hosted_try_copy(there, kernel, length);
}

/*
 * A stretch of a page that is in the program's own process, which the host copies. The host's code is not
 * one that stops where memory went away, so the kernel's side is its own bytes when it may.
 */
static vm_size_t
stretch_there(pmap_paddr_t there, char *kernel, vm_size_t length, bool write)
{
	char some[256];

	if (kernel_stays((vm_offset_t)kernel, length)) {
		return hosted_page_reach(there, kernel, length, write) ? length : 0;
	}
	length = MIN(length, sizeof(some));
	if (write) {
		length -= hosted_try_copy(some, kernel, length);
		return length != 0 && hosted_page_reach(there, some, length, true) ? length : 0;
	}
	return hosted_page_reach(there, some, length, false) ?
	       length - hosted_try_copy(kernel, some, length) : 0;
}

/* A word that others see whole. The caller has seen to it that it is inside a page. */
static vm_size_t
word_in(char *there, char *kernel, vm_size_t length)
{
	if (length == sizeof(uint32_t)) {
		*(uint32_t *)(void *)kernel = os_atomic_load((uint32_t *)(void *)there, relaxed);
	} else {
		*(uint64_t *)(void *)kernel = os_atomic_load((uint64_t *)(void *)there, relaxed);
	}
	return length;
}

static vm_size_t
word_out(char *there, char *kernel, vm_size_t length)
{
	if (length == sizeof(uint32_t)) {
		os_atomic_store((uint32_t *)(void *)there, *(uint32_t *)(void *)kernel, relaxed);
	} else {
		os_atomic_store((uint64_t *)(void *)there, *(uint64_t *)(void *)kernel, relaxed);
	}
	return length;
}

/* `map` is the program's, or VM_MAP_NULL when `other` is the kernel's memory too. */
static int
copy(vm_map_t map, vm_map_offset_t other, char *kernel, vm_size_t length, bool write,
    stretch_t stretch)
{
	const bool word = stretch == word_in || stretch == word_out;
	bool again = false;

	if (word) {
		if (hosted_window_one(map, other, kernel, length, write)) {
			return 0;
		}
	} else {
		const vm_size_t done = hosted_window_bytes(map, other, kernel, length, write);

		other += done;
		kernel += done;
		length -= done;
	}
	while (length != 0) {
		vm_size_t now = MIN(length, PAGE_SIZE - (other & PAGE_MASK));
		vm_size_t done = 0;
		bool there = true;

		if (!kernel_bring(kernel, now, !write)) {
			return EFAULT;
		}
		if (map == VM_MAP_NULL) {
			if (!kernel_bring((char *)(vm_offset_t)other, now, write)) {
				return EFAULT;
			}
			done = stretch((char *)(vm_offset_t)other, kernel, now);
		} else {
			/* The host shows a program nothing here, so bringing a page would change nothing. */
			if (other < hosted_table->user_start || other >= hosted_table->user_end) {
				return EFAULT;
			}
			const uint32_t rooms = hosted_pages_rooms();
			pmap_t pmap = map->pmap;
			pmap_paddr_t pa;
			bool room = true;

			simple_lock(&pmap->pm_space_lock, LCK_GRP_NULL);
			pa = hosted_space_page(pmap, other,
			    write ? HOSTED_ACCESS_WRITE : HOSTED_ACCESS_READ);
			there = pa != 0;
			/* The host does not promise that others see a word whole, so its page comes. */
			if (there && hosted_page_elsewhere(pa) && !word) {
				done = stretch_there(pa, kernel, now, write);
			}
			/* Nor does it come when it is the kernel's side that went away meanwhile. */
			if (there && done == 0 &&
			    (!hosted_page_elsewhere(pa) || kernel_there((vm_offset_t)kernel, !write))) {
				room = hosted_page_bring(pa);
				done = room ? stretch(PHYSMAP_PTOV(pa), kernel, now) : 0;
			}
			simple_unlock(&pmap->pm_space_lock);
			if (!there && !fault(map, other, write)) {
				return EFAULT;
			}
			if (!room) {
				hosted_pages_wait(rooms);
				continue;
			}
		}
		if (done == 0 && there) {
			if (!kernel_try_again(kernel, now, !write, again) ||
			    (map == VM_MAP_NULL &&
			    !kernel_try_again((char *)(vm_offset_t)other, now, write, again))) {
				return EFAULT;
			}
			again = true;
		} else {
			again = false;
		}
		other += done;
		kernel += done;
		length -= done;
	}
	return 0;
}

int
hosted_copy_in(vm_map_t map, vm_map_offset_t from, void *to, vm_size_t length)
{
	return copy(map, from, to, length, false, stretch_in);
}

int
hosted_copy_out(vm_map_t map, void *from, vm_map_offset_t to, vm_size_t length)
{
	return copy(map, to, from, length, true, stretch_out);
}

int
hosted_word_in(vm_map_t map, vm_map_offset_t from, void *to, vm_size_t length)
{
	return copy(map, from, to, length, false, word_in);
}

int
hosted_word_out(vm_map_t map, void *from, vm_map_offset_t to, vm_size_t length)
{
	return copy(map, to, from, length, true, word_out);
}

/*
 * A string is looked for its end in a copy of the kernel's, which the program cannot change between
 * the look and the use. Nothing after the end is written, and nothing in the next page is asked for.
 */
int
hosted_copy_string(vm_map_t map, vm_map_offset_t from, char *to, vm_size_t length, vm_size_t *copied)
{
	char some[128];
	vm_size_t at = 0;

	while (at < length) {
		vm_size_t now = MIN(MIN(length - at, sizeof(some)), PAGE_SIZE - ((from + at) & PAGE_MASK));
		vm_size_t bytes = 0;
		int error = copy(map, from + at, some, now, false, stretch_in);

		if (error == 0) {
			while (bytes < now && some[bytes++] != 0) {
			}
			error = copy(VM_MAP_NULL, (vm_offset_t)some, to + at, bytes, false, stretch_in);
		}
		if (error != 0) {
			return error;
		}
		at += bytes;
		if (some[bytes - 1] == 0) {
			*copied = at;
			return 0;
		}
	}
	*copied = at;
	return ENAMETOOLONG;
}

/*
 * A program's memory with no program: the kernel writes to it and reads it, from memory of its own
 * that it pages out. Says how many of the steps came out as they have to.
 */
static unsigned int
use_a_map(vm_map_t map, char *own)
{
	static const char text[] = "bytes on both sides of the end of a page";
	mach_vm_offset_t at = 0;
	user_addr_t across;
	vm_size_t copied = 0;
	uint32_t word = 0;
	unsigned int right = 0;

	if (mach_vm_allocate_kernel(map, &at, 2 * PAGE_SIZE,
	    VM_MAP_KERNEL_FLAGS_ANYWHERE(.vm_tag = VM_MEMORY_MALLOC)) != KERN_SUCCESS) {
		return right;
	}
	across = at + PAGE_SIZE - 8;
	right += copyout(text, across, sizeof(text)) == 0;
	right += copyin(across, own, sizeof(text)) == 0 && memcmp(own, text, sizeof(text)) == 0;
	right += copyinstr(across, own + PAGE_SIZE, PAGE_SIZE, &copied) == 0 && copied == sizeof(text) &&
	    memcmp(own + PAGE_SIZE, text, sizeof(text)) == 0;
	right += copyinstr(across, own, 4, &copied) == ENAMETOOLONG && copied == 4;
	right += copyout_atomic32(0x12345678, at) == 0 && copyin_atomic32(at, &word) == 0 &&
	    word == 0x12345678;

	/* What a program may only read is not written for it, and what it does not have is neither. */
	if (mach_vm_protect(map, at, PAGE_SIZE, FALSE, VM_PROT_READ) == KERN_SUCCESS) {
		right += copyout(text, at, sizeof(text)) == EFAULT;
		right += copyin(at, own, sizeof(word)) == 0 && memcmp(own, &word, sizeof(word)) == 0;
	}
	if (mach_vm_deallocate_kernel(map, at + PAGE_SIZE, PAGE_SIZE) == KERN_SUCCESS) {
		right += copyin(across, own, sizeof(text)) == EFAULT;
	}

	/* The kernel's own code touches a page of the kernel's that is not there, with this map. */
	right += !kernel_there((vm_offset_t)own + 2 * PAGE_SIZE, false) &&
	    *(volatile char *)(own + 2 * PAGE_SIZE) == 0;
	return right;
}

/*
 * Memory that the kernel pages out, touched by its own code as any of its functions does: nothing is
 * there before, and the host has the kernel bring it (hosted_fault()).
 */
static void
touch_report(void)
{
	volatile uint64_t *own;
	vm_offset_t at = 0;
	unsigned int right = 0;

	if (kmem_alloc(kernel_map, &at, 2 * PAGE_SIZE, KMA_PAGEABLE | KMA_DATA_SHARED,
	    VM_KERN_MEMORY_OSFMK) != KERN_SUCCESS) {
		return;
	}
	own = (volatile uint64_t *)at;
	right += !kernel_there(at, false) && own[0] == 0;
	own[PAGE_SIZE / sizeof(*own)] = at;
	right += own[PAGE_SIZE / sizeof(*own)] == at;
	/* The first page was only read until now. */
	own[1] = at;
	right += own[1] == at && own[0] == 0;
	printf("dsx: the kernel's own code touched memory that was not there, %u of 3 steps right\n",
	    right);
	kmem_free(kernel_map, at, 2 * PAGE_SIZE);
}

void
hosted_copy_report(void)
{
	touch_report();

	pmap_t pmap = pmap_create_options(get_task_ledger(kernel_task), 0, PMAP_CREATE_64BIT);
	vm_map_switch_context_t before;
	vm_offset_t own = 0;
	unsigned int right;
	vm_map_t map;

	if (pmap == PMAP_NULL) {
		printf("dsx: the host has no room for a program's memory\n");
		return;
	}
	map = vm_map_create_options(pmap, vm_compute_min_offset(), vm_compute_max_offset(TRUE),
	    VM_MAP_CREATE_DEFAULT);
	if (kmem_alloc(kernel_map, &own, 3 * PAGE_SIZE, KMA_PAGEABLE | KMA_DATA_SHARED,
	    VM_KERN_MEMORY_OSFMK) == KERN_SUCCESS) {
		before = vm_map_switch_to(map);
		right = use_a_map(map, (char *)own);
		vm_map_switch_back(before);
		printf("dsx: a program's memory was written and read, %u of 9 steps right\n", right);
		hosted_space_report();
		kmem_free(kernel_map, own, 3 * PAGE_SIZE);
	}
	vm_map_deallocate(map);
}
