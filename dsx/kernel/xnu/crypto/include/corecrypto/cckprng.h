/* SPDX-License-Identifier: Apache-2.0 */
/* The kernel's random generator, which hosted/hosted_crypto.c is. */
#ifndef _CORECRYPTO_CCKPRNG_H_
#define _CORECRYPTO_CCKPRNG_H_

#include <corecrypto/cc.h>

/* Interrupts are off while a processor makes so much. */
#define CCKPRNG_GENERATE_MAX_NBYTES     256

struct cckprng_ctx;

/* Puts what entropy there is into the buffer and says how much, or a negative number. */
typedef int32_t (*cckprng_getentropy)(size_t *size, void *entropy, void *argument);

struct cckprng_funcs {
	void (*init_with_getentropy)(struct cckprng_ctx *ctx, unsigned generators,
	    size_t seed_size, const void *seed, size_t nonce_size, const void *nonce,
	    cckprng_getentropy getentropy, void *argument);
	void (*initgen)(struct cckprng_ctx *ctx, unsigned generator);
	void (*reseed)(struct cckprng_ctx *ctx, size_t size, const void *seed);
	void (*refresh)(struct cckprng_ctx *ctx);
	void (*generate)(struct cckprng_ctx *ctx, unsigned generator, size_t size, void *out);
};

#endif /* _CORECRYPTO_CCKPRNG_H_ */
