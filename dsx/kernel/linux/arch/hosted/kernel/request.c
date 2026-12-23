// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The memory of a guest process that a device request uses, brought for the host's kernel.
 *
 * The host's kernel carries out a request to the host's GPU (kernel/device.c) on the process's own
 * memory. Where a page of it is not there yet (nobody touched it), or not there to write (a
 * process made by fork shares it until then), a request that this kernel carried out would have
 * the page brought by its fault. The host's kernel does not know this one: the request fails with
 * EFAULT, and nothing says at which address.
 *
 * The argument itself is known: the request's number says how long it is and which way it goes, so
 * it is brought before. What the argument points at only the host's driver knows. After EFAULT, the
 * argument is read as a driver's argument is made, of words of 64 bits: each that is an address the
 * process has memory at leads to more of the request, which may lead on in the same way (a
 * submission's list of parts, whose parts point at their data). All of it is brought, to read and
 * then to write, a page from each address first and twice as much each time after, and the request
 * is made again after each step. So a request brings no more than it needs by a factor of two, and
 * one whose memory is there costs nothing.
 *
 * How far memory may reach from an address is bounded by the numbers beside the address, one of
 * which is its length or its count wherever it is longer than one part. A request that still finds
 * no memory with all of that brought names an address the process does not have, and fails with
 * EFAULT as on any kernel.
 *
 * To make it again is what a program would see of a request made once: a driver copies what it is
 * given before it does anything, and a request with answers behind a pointer only asks.
 */

#include <linux/ioctl.h>
#include <linux/kernel.h>
#include <linux/mm.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/xarray.h>

#include <asm/host.h>
#include <asm/pass.h>

/* How often one part of a request leads to the next: a list, its parts, their data, its list. */
#define DEPTH		4
/* The most places a request's memory is brought at: the nearest to its argument first. */
#define PLACES		4096
/* How many words before and after an address may say how much is there. */
#define BESIDE		8
/* The most bytes one part of a list has. */
#define PART		128

#define WORDS		(PAGE_SIZE / sizeof(u64))

struct place {
	unsigned long at;
	/* How many bytes the request may use from there. */
	unsigned long most;
	unsigned int depth;
};

struct request {
	struct place *places;
	unsigned int count;
	/* The addresses among them. */
	struct xarray known;
	/* A page of the process's memory, as words. */
	u64 *words;
};

/* How many bytes the process has from `at` on, one area behind the other. */
static unsigned long room_from(unsigned long at)
{
	VMA_ITERATOR(areas, current->mm, at);
	struct vm_area_struct *vma;
	unsigned long end = at;

	if (at < PAGE_SIZE || at >= TASK_SIZE)
		return 0;
	for_each_vma(areas, vma) {
		/* A device's memory is the host's, which has it there already. */
		if (vma->vm_start > end || (vma->vm_flags & (VM_IO | VM_PFNMAP)))
			break;
		end = vma->vm_end;
	}
	return end - at;
}

/* The most that `number` of something is, in `room` bytes, or 0 when it is more. */
static unsigned long most_of(unsigned long number, unsigned long room)
{
	unsigned long part;

	for (part = PART; part; part >>= 1)
		if (number <= room / part)
			return number * part;
	return 0;
}

/* How much the request may use at the address in word `at` of `count`, of `room` bytes there. */
static unsigned long reach(const u64 *words, unsigned int count, unsigned int at,
			   unsigned long room)
{
	unsigned int i = at > BESIDE ? at - BESIDE : 0, end = min(count, at + BESIDE + 1);
	/* One part, wherever in its page it begins. */
	unsigned long most = min(room, 2 * PAGE_SIZE);

	for (; i < end; i++) {
		if (i == at || room_from(untagged_addr((unsigned long)words[i])))
			continue;
		most = max(most, most_of(words[i], room));
		most = max(most, most_of(lower_32_bits(words[i]), room));
		most = max(most, most_of(upper_32_bits(words[i]), room));
	}
	return most;
}

/* Notes the places the `length` bytes at `place` lead to. */
static void follow(struct request *request, const struct place *place, unsigned long length)
{
	unsigned long done, now;
	unsigned int i;

	for (done = 0; length - done >= sizeof(u64); done += now) {
		now = min(length - done, PAGE_SIZE);
		if (copy_from_user(request->words, (void __user *)(place->at + done), now))
			return;
		mmap_read_lock(current->mm);
		for (i = 0; i < now / sizeof(u64) && request->count < PLACES; i++) {
			unsigned long at = untagged_addr((unsigned long)request->words[i]);
			unsigned long room = room_from(at);

			if (!room || xa_insert(&request->known, at, xa_mk_value(1), GFP_KERNEL))
				continue;
			request->places[request->count++] = (struct place) {
				.at = at,
				.most = reach(request->words, now / sizeof(u64), i, room),
				.depth = place->depth + 1,
			};
		}
		mmap_read_unlock(current->mm);
		if (request->count == PLACES || fatal_signal_pending(current))
			return;
		cond_resched();
	}
}

/*
 * Brings `span` bytes from each place the argument `argument` leads to, in the way `access` says.
 * Whether there is more to bring with a longer one.
 */
static bool bring(struct request *request, const struct place *argument, unsigned long span,
		  unsigned int access)
{
	bool more = false;
	unsigned int i;

	xa_destroy(&request->known);
	request->places[0] = *argument;
	request->count = 1;
	for (i = 0; i < request->count; i++) {
		struct place place = request->places[i];
		unsigned long length = i ? min(place.most, span) : place.most;

		if (i && hosted_pass_bring(place.at, length, access) && length < place.most)
			more = true;
		if (place.depth < DEPTH)
			follow(request, &place, length);
		if (fatal_signal_pending(current))
			return false;
	}
	return more;
}

/* The request again and again, each time with more of its memory there. */
static long make_with_memory(long (*make)(const void *of), const void *of,
			     const struct place *argument)
{
	struct request request = {};
	unsigned long span;
	long result;
	bool more;

	xa_init(&request.known);
	request.words = kmalloc(PAGE_SIZE, GFP_KERNEL);
	request.places = kvmalloc_array(PLACES, sizeof(*request.places), GFP_KERNEL);
	if (!request.words || !request.places) {
		result = -ENOMEM;
		goto out;
	}
	for (span = PAGE_SIZE;; span *= 2) {
		more = bring(&request, argument, span, HOSTED_ACCESS_READ);
		result = make(of);
		if (result != -EFAULT)
			break;
		more |= bring(&request, argument, span, HOSTED_ACCESS_WRITE);
		result = make(of);
		if (result != -EFAULT || !more || fatal_signal_pending(current))
			break;
	}
out:
	xa_destroy(&request.known);
	kvfree(request.places);
	kfree(request.words);
	return result;
}

long hosted_request_make(long (*make)(const void *of), const void *of, unsigned int command,
			 unsigned long user)
{
	struct place argument = { .at = untagged_addr(user), .most = _IOC_SIZE(command) };
	long result;

	/*
	 * A driver writes its answer into the argument last, when the request is done: that must
	 * not be what fails. An argument the process does not have fails in the request itself.
	 */
	if (argument.most && _IOC_DIR(command) != _IOC_NONE)
		hosted_pass_bring(argument.at, argument.most, _IOC_DIR(command) & _IOC_READ ?
				  HOSTED_ACCESS_WRITE : HOSTED_ACCESS_READ);
	result = make(of);
	if (result != -EFAULT || !argument.most)
		return result;
	return make_with_memory(make, of, &argument);
}
