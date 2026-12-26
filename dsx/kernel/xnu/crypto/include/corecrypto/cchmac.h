/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCHMAC_H_
#define _CORECRYPTO_CCHMAC_H_

#include <corecrypto/ccdigest.h>

#if defined(__cplusplus)
extern "C" {
#endif

struct cchmac_ctx {
	uint64_t word;
};
typedef struct cchmac_ctx *cchmac_ctx_t;

/* The library's context has room for every digest, so a small one's is not smaller. */
#define CCHMAC_CTX_SIZE         280

#define cchmac_ctx_decl(state_size, block_size, name) \
	struct cchmac_ctx name[cc_ctx_n(struct cchmac_ctx, CCHMAC_CTX_SIZE)]
#define cchmac_di_decl(di, name)        cchmac_ctx_decl((di)->state_size, (di)->block_size, name)
#define cchmac_di_size(di)              ((size_t)CCHMAC_CTX_SIZE)
#define cchmac_di_clear(di, ctx)        cc_clear(CCHMAC_CTX_SIZE, ctx)

void cchmac_init(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned long key_size,
    const void *key);
void cchmac_update(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned long size,
    const void *data);
void cchmac_final(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned char *mac);
void cchmac(const struct ccdigest_info *di, unsigned long key_size, const void *key,
    unsigned long size, const void *data, unsigned char *mac);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCHMAC_H_ */
