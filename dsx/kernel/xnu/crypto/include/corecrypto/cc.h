/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What XNU includes as <corecrypto/...>. Apple's headers of that name are not used: their licence
 * does not let a kernel made with them be handed on. These were written from the kernel's own code
 * that calls them, and declare what it calls and nothing else. The names are the kernel's; what is
 * behind them is this folder's, and the cryptography is BearSSL's and Monocypher's.
 */
#ifndef _CORECRYPTO_CC_H_
#define _CORECRYPTO_CC_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__cplusplus)
extern "C" {
#endif

/* How many elements of a context's type hold `size` bytes. */
#define cc_ctx_n(type, size)            (((size) + sizeof(type) - 1) / sizeof(type))
#define cc_ctx_sizeof(type, size)       (cc_ctx_n(type, size) * sizeof(type))

#define cc_memcpy(to, from, size)       memcpy(to, from, size)

/* Writes zeros that the compiler does not leave out. */
void cc_clear(size_t size, void *data);

/* Zero when both are the same, in a time that does not say where they differ. */
int cc_cmp_safe(size_t size, const void *a, const void *b);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CC_H_ */
