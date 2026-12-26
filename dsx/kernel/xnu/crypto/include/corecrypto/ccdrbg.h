/* SPDX-License-Identifier: Apache-2.0 */
/* The generator of NIST SP 800-90A that is made of HMAC. */
#ifndef _CORECRYPTO_CCDRBG_H_
#define _CORECRYPTO_CCDRBG_H_

#include <corecrypto/ccdigest.h>

#if defined(__cplusplus)
extern "C" {
#endif

#define CCDRBG_STATUS_OK        0
#define CCDRBG_STATUS_ERROR     (-1)

struct ccdrbg_state {
	uint64_t words[18];
};

struct ccdrbg_nisthmac_custom {
	const struct ccdigest_info *di;
	int strictFIPS;         /* not read: the caller says when new entropy comes */
};

struct ccdrbg_info {
	size_t size;
	const struct ccdigest_info *di;
};

void ccdrbg_factory_nisthmac(struct ccdrbg_info *info, const struct ccdrbg_nisthmac_custom *custom);

int ccdrbg_init(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t entropy_size, const void *entropy, size_t nonce_size, const void *nonce,
    size_t personal_size, const void *personal);
int ccdrbg_reseed(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t entropy_size, const void *entropy, size_t additional_size, const void *additional);
int ccdrbg_generate(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t size, void *out, size_t additional_size, const void *additional);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCDRBG_H_ */
