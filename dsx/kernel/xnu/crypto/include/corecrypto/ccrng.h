/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCRNG_H_
#define _CORECRYPTO_CCRNG_H_

#include <corecrypto/cc.h>

struct ccrng_state {
	int (*generate)(struct ccrng_state *rng, size_t size, void *out);
};

#define ccrng_generate(rng, size, out)  ((rng)->generate((rng), (size), (out)))

#endif /* _CORECRYPTO_CCRNG_H_ */
