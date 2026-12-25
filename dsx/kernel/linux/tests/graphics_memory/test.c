// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The hosted kernel's graphics memory device (arch/hosted/net/graphics_memory.c) while the
 * renderer comes and goes: the driver's own code, over kernel.h, with a renderer the test plays.
 *
 * graphics_memory.c is included by prepare.sh's copy of it, which has none of its #include lines.
 */

#include "kernel.h"

#include "graphics_memory.body.c"

static int failures;

#define EXPECT(condition)								\
	do {										\
		if (!(condition)) {							\
			fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #condition); \
			failures++;							\
		}									\
	} while (0)

/* A file of the device, as a process opens it. The mappings of all are of one inode. */
static struct address_space device_mapping;

static int device_open(struct file *file)
{
	memset(file, 0, sizeof(*file));
	file->f_mapping = &device_mapping;
	return registered->fops->open(NULL, file);
}

static void device_close(struct file *file)
{
	registered->fops->release(NULL, file);
}

static struct dsa_graphics_memory_info device_info(struct file *file)
{
	struct dsa_graphics_memory_info info;

	memset(&info, 0xff, sizeof(info));
	registered->fops->unlocked_ioctl(file, DSA_GRAPHICS_MEMORY_INFO, (unsigned long)&info);
	return info;
}

/* The renderer backs 64 KiB at `offset` and grants it in entry `slot` with `key`. */
static void grant(struct renderer *renderer, u64 slot, u64 offset, u64 key)
{
	u64 *entry = (u64 *)(renderer->table + (slot + 1) * DSA_GRANT_ENTRY_BYTES);
	u64 slots = slot + 1;

	renderer_says(renderer, DSA_LINK_GROW_PIECE, offset, DSA_GRAPHICS_GRANULE, slot + 1);
	entry[1] = offset;
	entry[2] = DSA_GRAPHICS_GRANULE;
	entry[3] = 1;
	entry[0] = key;
	memcpy(renderer->table + DSA_GRANTS_SLOTS_AT, &slots, sizeof(slots));
}

static long bind(struct file *file, u64 offset, u64 key)
{
	struct dsa_graphics_memory_grant grant = { offset, DSA_GRAPHICS_GRANULE, key };

	return registered->fops->unlocked_ioctl(file, DSA_GRAPHICS_MEMORY_BIND,
						(unsigned long)&grant);
}

static long let_go(struct file *file, u64 offset)
{
	return registered->fops->unlocked_ioctl(file, DSA_GRAPHICS_MEMORY_RELEASE,
						(unsigned long)&offset);
}

static int map(struct file *file, struct vm_area_struct *vma, u64 offset, size_t place)
{
	int error;

	memset(vma, 0, sizeof(*vma));
	vma->vm_end = DSA_GRAPHICS_GRANULE;
	vma->vm_flags = VM_SHARED;
	vma->vm_pgoff = offset >> PAGE_SHIFT;
	error = registered->fops->mmap(file, vma);
	device_mapping.mappings[place] = error ? NULL : vma;
	return error;
}

/*
 * A renderer rested while a process still held a grant of it, and came back. Every open was
 * refused until that grant was let go, so each process that started meanwhile copied its pictures
 * for as long as it lived.
 */
static void the_next_renderers_memory_is_there_while_a_grant_of_the_last_one_is_held(void)
{
	struct renderer first, next;
	struct file held, opened;
	struct vm_area_struct old, new;

	renderer_starts(&first, 1);
	EXPECT(!device_open(&held));
	EXPECT(device_info(&held).region_id == 1);
	grant(&first, 0, 0, 77);
	EXPECT(!bind(&held, 0, 77));
	EXPECT(!map(&held, &old, 0, 0));
	EXPECT(old.mapped[0] && page_address(old.mapped[0]) == first.pieces[0]);
	renderer_ends(&first);

	renderer_starts(&next, 2);
	EXPECT(!device_open(&opened));
	EXPECT(device_info(&opened).region_id == 2);
	EXPECT(device_info(&opened).length == 64 << 20);
	/* The first grant of each renderer has the same offset and the same entry. */
	grant(&next, 0, 0, 88);
	EXPECT(!bind(&opened, 0, 88));
	EXPECT(!map(&opened, &new, 0, 1));
	EXPECT(new.mapped[0] && page_address(new.mapped[0]) == next.pieces[0]);

	/* Letting go of the old one leaves the new one as it is. */
	EXPECT(!let_go(&held, 0));
	EXPECT(!old.mapped[0]);
	EXPECT(new.mapped[0]);
	EXPECT(*(u64 *)(next.table + DSA_UNIT_TABLE_BYTES + DSA_RELEASE_SLOT_ENTRY_BYTES) ==
	       (1 << 2 | DSA_SLOT_BOUND));

	/* And the new one goes as ever. */
	EXPECT(!let_go(&opened, 0));
	EXPECT(!new.mapped[0]);
	device_close(&held);
	device_close(&opened);
	renderer_ends(&next);
	EXPECT(lent == 0);
}

static void a_renderer_that_went_leaves_only_what_is_held(void)
{
	struct renderer renderer;
	struct file one, other;

	renderer_starts(&renderer, 1);
	EXPECT(!device_open(&one));
	EXPECT(!device_open(&other));
	grant(&renderer, 0, 0, 77);
	grant(&renderer, 1, DSA_GRAPHICS_GRANULE, 78);
	grant(&renderer, 2, 2 * DSA_GRAPHICS_GRANULE, 79);
	EXPECT(!bind(&one, 0, 77));
	EXPECT(!bind(&other, DSA_GRAPHICS_GRANULE, 78));
	EXPECT(lent == 4);
	renderer_ends(&renderer);
	/* The table and the piece nobody holds are free, though files are open and two are held. */
	EXPECT(lent == 2);

	/* The file says that its renderer is gone, and binds nothing more. */
	EXPECT(device_info(&one).length == 0);
	EXPECT(bind(&one, 2 * DSA_GRAPHICS_GRANULE, 79) == -ENODEV);

	EXPECT(!let_go(&one, 0));
	EXPECT(lent == 1);
	/* A file that closes lets go of what it holds. */
	device_close(&other);
	EXPECT(lent == 0);
	device_close(&one);
}

static void a_renderer_the_host_has_not_heard_of_yet_is_connected_to(void)
{
	struct renderer renderer;
	struct file file;

	EXPECT(device_open(&file) == -ENODEV);
	renderer_starts(&renderer, 1);
	EXPECT(!device_open(&file));
	device_close(&file);
	renderer_ends(&renderer);
	EXPECT(lent == 0);
	EXPECT(device_open(&file) == -ENODEV);
}

int main(void)
{
	start_driver();
	a_renderer_the_host_has_not_heard_of_yet_is_connected_to();
	a_renderer_that_went_leaves_only_what_is_held();
	the_next_renderers_memory_is_there_while_a_grant_of_the_last_one_is_held();
	if (failures) {
		fprintf(stderr, "%d failures\n", failures);
		return 1;
	}
	puts("hosted graphics memory: all passed");
	return 0;
}
