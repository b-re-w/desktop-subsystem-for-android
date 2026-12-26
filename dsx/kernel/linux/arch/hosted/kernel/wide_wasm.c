// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * The product of two numbers of 128 bits, which the compiler calls where WebAssembly has no
 * instruction: also to see whether a product of 64 bits overflows. A processor's kernel never
 * needs it, and the kernel is linked with no library of the compiler's.
 */

#include <linux/limits.h>
#include <linux/linkage.h>
#include <linux/types.h>

union wide {
	__int128 whole;
	struct {
		u64 low;
		u64 high;
	};
};

__int128 __multi3(__int128 a, __int128 b);
__int128 __multi3(__int128 a, __int128 b)
{
	union wide x = { .whole = a }, y = { .whole = b }, product;
	u64 low = (x.low & U32_MAX) * (y.low & U32_MAX);
	u64 middle = (x.low >> 32) * (y.low & U32_MAX) + (low >> 32);
	u64 other = (x.low & U32_MAX) * (y.low >> 32) + (middle & U32_MAX);

	product.low = (other << 32) | (low & U32_MAX);
	product.high = (x.low >> 32) * (y.low >> 32) + (middle >> 32) + (other >> 32) +
		       x.high * y.low + x.low * y.high;
	return product.whole;
}
