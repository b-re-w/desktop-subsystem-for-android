// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The guest's graphics memory as programs of the guest find it, with a table written here where
 * the renderer would write it: a program has only the memory it knows the key of, no two have the
 * same, and memory the renderer took back is told of as soon as its program lets it go.
 *
 * This is graphics_memory.c with memory of the test's own where a connection's would be, so it is
 * built instead of that file (Makefile), in a kernel that is made to be tested.
 */

#include "link.h"

struct link_shared {
	unsigned long count;
	struct page *pieces[];
};

static struct page *test_piece(struct link_shared *shared, unsigned long index);
static void test_unshare(struct link_shared *shared);
#define hosted_link_piece	test_piece
#define hosted_link_unshare	test_unshare

#include "graphics_memory.c"

#undef pr_fmt
#define pr_fmt(fmt) "hosted_graphics_memory: " fmt

/* Two pieces of the window, one after the other, and a granule after them that has none. */
#define FIRST		0ULL
#define FIRST_LENGTH	(2 * DSA_GRAPHICS_GRANULE)
#define SECOND		FIRST_LENGTH
#define SECOND_LENGTH	DSA_GRAPHICS_GRANULE
#define WINDOW		(4 * DSA_GRAPHICS_GRANULE)
/* Keys as the renderer makes them: any number but 0. */
#define FIRST_KEY	0x1122334455667788ULL
#define SECOND_KEY	0x99aabbccddeeff01ULL
#define FAR_KEY		0x0f1e2d3c4b5a6978ULL
/* The first entry of the table's second unit. */
#define FAR_SLOT	(DSA_UNIT_SLOTS - 1)

static struct page *test_piece(struct link_shared *shared, unsigned long index)
{
	return index < shared->count ? shared->pieces[index] : NULL;
}

static void test_unshare(struct link_shared *shared)
{
	unsigned long piece;

	for (piece = 0; piece < shared->count; piece++)
		__free_pages(shared->pieces[piece], get_order(HOSTED_SHARE_PIECE));
	kfree(shared);
}

static struct gfx_part *__init part_of(u64 at, u64 length)
{
	unsigned long count = DIV_ROUND_UP(length, HOSTED_SHARE_PIECE);
	struct gfx_part *part = kzalloc(sizeof(*part), GFP_KERNEL);

	if (!part)
		return NULL;
	part->at = at;
	part->piece = at;
	part->length = length;
	part->shared = kzalloc(struct_size(part->shared, pieces, count), GFP_KERNEL);
	if (!part->shared)
		goto fail;
	for (; part->shared->count < count; part->shared->count++) {
		struct page *first = alloc_pages(GFP_KERNEL | __GFP_ZERO,
						 get_order(HOSTED_SHARE_PIECE));

		if (!first)
			goto fail;
		part->shared->pieces[part->shared->count] = first;
	}
	return part;
fail:
	gfx_part_free(part);
	return NULL;
}

/* The table the renderer would make: 0 once `gfx` is it. */
static int __init make_table(void)
{
	struct gfx_table *table = kzalloc(sizeof(*table), GFP_KERNEL);
	struct gfx_part *first, *second;

	if (!table)
		return -ENOMEM;
	xa_init(&table->units);
	xa_init(&table->window);
	xa_init(&table->bound_slots);
	table->number = ida_alloc_max(&gfx_numbers, DSA_TABLES_MOST - 1, GFP_KERNEL);
	table->window_length = WINDOW;
	table->units_most = 2;
	table->first = part_of(0, DSA_UNIT_BYTES);
	first = part_of(FIRST, FIRST_LENGTH);
	second = part_of(SECOND, SECOND_LENGTH);
	if (table->number < 0 || !table->first || !first || !second || gfx_window_insert(table, first)) {
		gfx_part_free(first);
		gfx_part_free(second);
		goto fail;
	}
	if (gfx_window_insert(table, second)) {
		gfx_part_free(second);
		goto fail;
	}
	gfx = table;
	return 0;
fail:
	gfx_table_free(table);
	return -ENOMEM;
}

/* How many entries the header says there are. */
static void __init count_entries(u64 count)
{
	WRITE_ONCE(*(u64 *)gfx_part_at(gfx->first, DSA_GRANTS_SLOTS_AT), count);
}

static void __init write_entry(u64 slot, u64 key, u64 offset, u64 length, u64 seq)
{
	u8 *entry = gfx_entry(gfx, slot);

	*(u64 *)(entry + DSA_GRANT_OFFSET_AT) = offset;
	*(u64 *)(entry + DSA_GRANT_LENGTH_AT) = length;
	*(u64 *)(entry + DSA_GRANT_SEQ_AT) = seq;
	WRITE_ONCE(*(u64 *)(entry + DSA_GRANT_KEY_AT), key);
}

static bool __init is(long got, long wanted, const char *what)
{
	if (got == wanted)
		return true;
	pr_err("%s: %ld, not %ld\n", what, got, wanted);
	return false;
}

static long __init bind(struct file *program, u64 key, u64 offset, u64 length)
{
	struct dsa_graphics_memory_grant grant = { .offset = offset, .length = length, .key = key };

	return gfx_bind(program->private_data, &grant);
}

static long __init let_go(struct file *program, u64 offset)
{
	return gfx_release_grant(program->private_data, offset);
}

static bool __init has(struct file *program, u64 offset, u64 length)
{
	bool holds;

	mutex_lock(&gfx_lock);
	holds = gfx_holds(program->private_data, offset, length);
	mutex_unlock(&gfx_lock);
	return holds;
}

/* What a program is told that maps what it holds no grant of: it never gets as far as a page. */
static int __init map_refused(struct file *program, u64 offset, u64 length, vm_flags_t flags)
{
	struct vm_area_struct vma = {
		.vm_start = 0x10000000,
		.vm_end = 0x10000000 + length,
		.vm_pgoff = offset >> PAGE_SHIFT,
	};

	vm_flags_init(&vma, flags);
	return gfx_mmap(program, &vma);
}

/* Where the programs' mappings of the device would be. */
static struct address_space mappings;

/* A program that opened the device. */
static int __init open_as(struct file *program)
{
	struct gfx_file *file = kzalloc(sizeof(*file), GFP_KERNEL);

	if (!file)
		return -ENOMEM;
	xa_init(&file->grants);
	file->table = gfx;
	file->table->files++;
	file->mapping = &mappings;
	program->private_data = file;
	return 0;
}

static bool __init pr7_a_program_maps_only_the_memory_it_has_the_key_of(struct file *one,
									struct file *other)
{
	bool right;

	write_entry(0, FIRST_KEY, FIRST, FIRST_LENGTH, 5);
	write_entry(1, SECOND_KEY, SECOND, SECOND_LENGTH, 6);
	count_entries(2);

	right = is(bind(one, FAR_KEY, FIRST, FIRST_LENGTH), -EACCES, "a key nobody gave");
	right &= is(bind(one, 0, FIRST, FIRST_LENGTH), -EINVAL, "no key");
	/* A key is for its own memory, all of it and no more. */
	right &= is(bind(one, FIRST_KEY, SECOND, SECOND_LENGTH), -EACCES, "another's memory");
	right &= is(bind(one, FIRST_KEY, FIRST, SECOND_LENGTH), -EACCES, "a part of its memory");
	right &= is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH + SECOND_LENGTH), -EACCES,
		    "more than its memory");
	right &= is(bind(one, FIRST_KEY, WINDOW, FIRST_LENGTH), -EINVAL, "past the window");
	right &= is(has(one, FIRST, PAGE_SIZE), false, "held after it was refused");

	right &= is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH), 0, "its own memory");
	right &= is(has(one, FIRST, FIRST_LENGTH), true, "held once it showed the key");
	right &= is(has(one, FIRST, FIRST_LENGTH + PAGE_SIZE), false, "more than it holds");
	right &= is(map_refused(one, SECOND, PAGE_SIZE, VM_SHARED), -EACCES,
		    "mapping memory it does not hold");
	right &= is(map_refused(other, FIRST, PAGE_SIZE, VM_SHARED), -EACCES,
		    "mapping what another program holds");
	/* A copy of its own would be other memory than the renderer's. */
	right &= is(map_refused(one, FIRST, PAGE_SIZE, 0), -EINVAL, "mapping a copy");

	/* One program has it at a time, whoever else knows the key. */
	right &= is(bind(other, FIRST_KEY, FIRST, FIRST_LENGTH), -EBUSY, "what another holds");
	right &= is(let_go(other, FIRST), -EINVAL, "letting go of what another holds");
	right &= is(let_go(one, FIRST), 0, "letting go");
	right &= is(has(one, FIRST, PAGE_SIZE), false, "held after it was let go");
	right &= is(bind(other, FIRST_KEY, FIRST, FIRST_LENGTH), 0, "once it was let go");
	right &= is(let_go(other, FIRST), 0, "letting go of it again");
	return right;
}

static bool __init pr7_the_table_is_read_as_far_as_it_has_grown(struct file *one)
{
	struct gfx_part *unit;
	bool right;

	/* The renderer counts the entry before it has the memory for it. */
	count_entries(FAR_SLOT + 1);
	right = is(bind(one, FAR_KEY, SECOND, SECOND_LENGTH), -EACCES, "a unit that is not there");
	unit = part_of(1, DSA_UNIT_BYTES);
	if (!unit || xa_insert(&gfx->units, 1, unit, GFP_KERNEL)) {
		gfx_part_free(unit);
		return is(-ENOMEM, 0, "a second unit");
	}
	write_entry(FAR_SLOT, FAR_KEY, SECOND, SECOND_LENGTH, 7);
	count_entries(2);
	right &= is(bind(one, FAR_KEY, SECOND, SECOND_LENGTH), -EACCES, "an entry past the count");
	count_entries(FAR_SLOT + 1);
	right &= is(bind(one, FAR_KEY, SECOND, SECOND_LENGTH), 0, "the second unit's entry");
	right &= is(READ_ONCE(*gfx_slot(gfx, FAR_SLOT)), 7 << 2 | DSA_SLOT_BOUND, "its slot");
	right &= is(let_go(one, SECOND), 0, "letting go of it");
	return right;
}

static atomic_t notes = ATOMIC_INIT(0);

static void note_counted(struct work_struct *work)
{
	atomic_inc(&notes);
}

static int __init noted(void)
{
	flush_work(&gfx_note_work);
	return atomic_read(&notes);
}

static bool __init nfr3_the_renderer_is_told_when_memory_it_took_back_is_let_go(struct file *one)
{
	bool right;

	INIT_WORK(&gfx_note_work, note_counted);
	right = is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH), 0, "its own memory");
	right &= is(READ_ONCE(*gfx_slot(gfx, 0)), 5 << 2 | DSA_SLOT_BOUND, "the slot, held");
	/* Memory nobody asked back for is let go without a word on a connection. */
	right &= is(let_go(one, FIRST), 0, "letting go");
	right &= is(READ_ONCE(*gfx_slot(gfx, 0)), 5 << 2 | DSA_SLOT_RELEASED, "the slot, let go");
	right &= is(noted(), 0, "notes of memory that was not taken back");

	right &= is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH), 0, "its own memory again");
	/* The renderer takes the memory back: the key is no more. */
	write_entry(0, 0, FIRST, FIRST_LENGTH, 5);
	right &= is(has(one, FIRST, FIRST_LENGTH), true, "held until it is let go");
	right &= is(let_go(one, FIRST), 0, "letting go of what was taken back");
	right &= is(READ_ONCE(*gfx_slot(gfx, 0)), 5 << 2 | DSA_SLOT_RELEASED, "its slot, let go");
	right &= is(noted(), 1, "notes of memory that was taken back");
	right &= is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH), -EACCES, "a key taken back");
	INIT_WORK(&gfx_note_work, gfx_note);
	return right;
}

static bool __init nfr3_memory_stays_with_its_program_when_the_renderer_goes(struct file *one)
{
	struct gfx_table *table = gfx;
	int number = table->number, next;
	bool right;

	right = is(bind(one, SECOND_KEY, SECOND, SECOND_LENGTH), 0, "its own memory");
	/* As the renderer's reader leaves it. */
	mutex_lock(&gfx_lock);
	gfx_table_gone(table);
	mutex_unlock(&gfx_lock);
	right &= is(!!gfx, false, "a renderer that is there once it went");
	right &= is(has(one, SECOND, SECOND_LENGTH), true, "held after the renderer went");
	right &= is(!!xa_load(&table->window, SECOND / DSA_GRAPHICS_GRANULE), true,
		    "the memory a program holds");
	right &= is(!!xa_load(&table->window, FIRST / DSA_GRAPHICS_GRANULE), false,
		    "the memory nobody held");
	right &= is(bind(one, FIRST_KEY, FIRST, FIRST_LENGTH), -ENODEV,
		    "memory of a renderer that is gone");
	right &= is(let_go(one, SECOND), 0, "letting go after the renderer went");
	right &= is(!!xa_load(&table->window, SECOND / DSA_GRAPHICS_GRANULE), false,
		    "the memory once nobody holds it");
	/* The last program to close the device takes the table with it, and its number is free. */
	gfx_release(NULL, one);
	next = ida_alloc_max(&gfx_numbers, DSA_TABLES_MOST - 1, GFP_KERNEL);
	right &= is(next, number, "the number of a table that is gone");
	if (next >= 0)
		ida_free(&gfx_numbers, next);
	return right;
}

static struct file one __initdata, other __initdata;

static int __init graphics_memory_test(void)
{
	bool right;

	address_space_init_once(&mappings);
	if (gfx || make_table() || open_as(&one) || open_as(&other)) {
		pr_err("FAILED: no table to look at\n");
		return 0;
	}
	right = pr7_a_program_maps_only_the_memory_it_has_the_key_of(&one, &other);
	pr_info("%s: a program has only the memory it knows the key of, and has it alone\n",
		right ? "PASSED" : "FAILED");
	right = pr7_the_table_is_read_as_far_as_it_has_grown(&one);
	pr_info("%s: the table is read as far as it has grown\n", right ? "PASSED" : "FAILED");
	right = nfr3_the_renderer_is_told_when_memory_it_took_back_is_let_go(&one);
	pr_info("%s: the renderer is told once memory it took back is let go\n",
		right ? "PASSED" : "FAILED");
	gfx_release(NULL, &other);
	right = nfr3_memory_stays_with_its_program_when_the_renderer_goes(&one);
	pr_info("%s: memory stays with its program when the renderer goes\n",
		right ? "PASSED" : "FAILED");
	return 0;
}
late_initcall(graphics_memory_test);
