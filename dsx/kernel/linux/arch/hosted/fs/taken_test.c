// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * nfr9_a_write_leaves_the_host_its_room_whatever_changed_since_the_last_answer
 *
 * A volume that this file is the host of. What programs wrote to pages they map and is not on the
 * volume yet is no room for others. What files take while the host answers is not taken twice. And
 * when a program of the host fills the volume right after an answer, files take one step at most of
 * what is the host's. What is kept for the system is not a program's, as a call that takes much at once or
 * as many that take little, and is the system's. What files let go of and the host does not have yet is said
 * to be free, and nobody is given it.
 */

#include <linux/errno.h>
#include <linux/init.h>
#include <linux/printk.h>

#include "taken.h"

static struct {
	struct taken taken;
	/* What the host's other programs leave free, before what the files here took. */
	unsigned long free;
	u64 waiting;
	u64 kept;
	u64 coming;
	/* Whether who asks is the system. */
	bool system;
	/* What other files take while the host answers. */
	u64 meanwhile;
	unsigned int asked;
} volume __initdata;

static long __init answer(void *of, struct taken_answer *answer)
{
	unsigned long taken = atomic64_read(&volume.taken.bytes);

	volume.asked++;
	answer->waiting = volume.waiting;
	answer->kept = volume.kept;
	answer->coming = volume.coming;
	answer->total = 1UL << 40;
	answer->free = volume.free > taken ? volume.free - taken : 0;
	atomic64_add(volume.meanwhile, &volume.taken.bytes);
	return 0;
}

static bool __init may(void *of)
{
	return volume.system;
}

static void __init begin(unsigned long free)
{
	atomic64_set(&volume.taken.bytes, 0);
	volume.taken.most = 0;
	volume.taken.all = 0;
	volume.free = free;
	volume.waiting = 0;
	volume.kept = 0;
	volume.coming = 0;
	volume.system = false;
	volume.meanwhile = 0;
	volume.asked = 0;
}

static long __init take(u64 length)
{
	return taken_take(&volume.taken, length, answer, may, NULL);
}

static int __init taken_test(void)
{
	bool waiting, meanwhile, whole, kept, coming;
	struct taken_answer said = {};
	u64 over;

	begin(HOST_KEEPS + SZ_8M);
	volume.waiting = SZ_8M;
	waiting = take(SZ_4K) == -ENOSPC && !taken_look(&volume.taken, answer, NULL, &said) &&
		  !said.free;
	volume.waiting = SZ_4M;
	waiting = waiting && !take(SZ_4M) && take(SZ_4K) == -ENOSPC;

	/* Of ten there are free, six go while the host says ten. */
	begin(HOST_KEEPS + 10 * SZ_1M);
	volume.meanwhile = 6 * SZ_1M;
	meanwhile = take(5 * SZ_1M) == -ENOSPC;
	begin(HOST_KEEPS + 10 * SZ_1M);
	volume.meanwhile = 6 * SZ_1M;
	meanwhile = meanwhile && !take(4 * SZ_1M);

	/* The host says a gigabyte, and then has none of it left. */
	begin(HOST_KEEPS + SZ_1G);
	if (!take(SZ_64K))
		volume.free = HOST_KEEPS;
	while (!take(SZ_64K) && atomic64_read(&volume.taken.bytes) < SZ_1G)
		;
	over = atomic64_read(&volume.taken.bytes);

	/* What is asked for at once is there or not, however large it is, and small writes seldom ask. */
	begin(HOST_KEEPS + SZ_1G);
	whole = !take(SZ_512M) && take(SZ_1G) == -ENOSPC;
	volume.asked = 0;
	while (!take(SZ_64K))
		;
	whole = whole && atomic64_read(&volume.taken.bytes) == SZ_1G &&
		volume.asked <= SZ_512M / TAKEN_STEP + 1;

	/* A gigabyte, of which 128 MiB are kept. */
	begin(HOST_KEEPS + SZ_1G);
	volume.kept = SZ_128M;
	kept = !taken_look(&volume.taken, answer, NULL, &said) && said.free == SZ_1G &&
	       take(SZ_1G - SZ_64M) == -ENOSPC && !take(SZ_1G - SZ_128M - SZ_1M);
	while (!take(SZ_64K))
		;
	kept = kept && atomic64_read(&volume.taken.bytes) == SZ_1G - SZ_128M;
	volume.system = true;
	kept = kept && take(SZ_128M + SZ_4K) == -ENOSPC && !take(SZ_4K);
	/* What the system was given of it is no way in for a program. */
	volume.system = false;
	kept = kept && take(SZ_4K) == -ENOSPC;
	volume.system = true;
	volume.asked = 0;
	while (!take(SZ_4K))
		;
	kept = kept && atomic64_read(&volume.taken.bytes) == SZ_1G &&
	       volume.asked <= SZ_128M / TAKEN_STEP + 2;

	/* Eight are free, and sixteen come, four of which are needed for what is to be written. */
	begin(HOST_KEEPS + SZ_8M);
	volume.waiting = SZ_4M;
	volume.coming = SZ_16M;
	coming = !taken_look(&volume.taken, answer, NULL, &said) && said.free == SZ_16M + SZ_4M &&
		 take(SZ_8M) == -ENOSPC && !take(SZ_4M) && take(SZ_4K) == -ENOSPC;
	begin(HOST_KEEPS - SZ_8M);
	volume.coming = SZ_16M;
	coming = coming && !taken_look(&volume.taken, answer, NULL, &said) && said.free == SZ_8M &&
		 take(SZ_4K) == -ENOSPC;

	pr_info("hosted_taken: %s: what is to be written is %s, what is taken during an answer is %s, %llu bytes of the host's were taken after an old answer, all there is was %s, what is kept is %s, and what comes back is %s\n",
		waiting && meanwhile && over <= TAKEN_STEP && whole && kept && coming ? "PASSED" : "FAILED",
		waiting ? "counted" : "not counted", meanwhile ? "counted" : "not counted", over,
		whole ? "given" : "not given", kept ? "the system's" : "not the system's alone",
		coming ? "said and not given" : "not said, or given");
	return 0;
}
late_initcall(taken_test);
