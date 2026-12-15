// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The host's random numbers as the machine's source of them (/dev/hwrng), for a guest whose
 * programs seed their own from it.
 */

#include <linux/hw_random.h>
#include <linux/init.h>
#include <linux/minmax.h>
#include <linux/string.h>

#include <asm/archrandom.h>

static int hosted_rng_read(struct hwrng *rng, void *data, size_t most, bool wait)
{
	unsigned long words[8];
	size_t bytes = min(most, sizeof(words));

	if (!hosted_random(words, ARRAY_SIZE(words)))
		return -EIO;
	memcpy(data, words, bytes);
	memzero_explicit(words, sizeof(words));
	return bytes;
}

static struct hwrng hosted_rng = {
	.name		= "host",
	.read		= hosted_rng_read,
	/* All of each bit is random: of 1024 parts, 1024. */
	.quality	= 1024,
};

static int __init hosted_rng_init(void)
{
	return hwrng_register(&hosted_rng);
}
device_initcall(hosted_rng_init);
