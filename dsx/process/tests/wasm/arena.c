/* SPDX-License-Identifier: Apache-2.0 */
/*
 * elfconv clears the 256 MiB it gives its guest, which touches all of it, and then the memory of
 * the process says nothing about the program. New WebAssembly memory is already zero, so that
 * one fill is left out (-Wl,--wrap=memset).
 */
#include <stddef.h>

void *__real_memset(void *to, int value, size_t size);

void *__wrap_memset(void *to, int value, size_t size)
{
	if (value == 0 && size >= 256u << 20)
		return to;
	return __real_memset(to, value, size);
}
