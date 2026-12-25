/* SPDX-License-Identifier: Apache-2.0 */
/* The functions of C's library that the two libraries call, which the kernel has. */
#ifndef _DSX_CRYPTO_STRING_H_
#define _DSX_CRYPTO_STRING_H_

#include <stddef.h>

int memcmp(const void *, const void *, size_t);
void *memcpy(void *, const void *, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
size_t strlen(const char *);

#endif /* _DSX_CRYPTO_STRING_H_ */
