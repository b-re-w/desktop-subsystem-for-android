/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCCHACHA20POLY1305_H_
#define _CORECRYPTO_CCCHACHA20POLY1305_H_

#include <corecrypto/cc.h>

#if defined(__cplusplus)
extern "C" {
#endif

#define CCCHACHA20_KEY_NBYTES                   32
#define CCCHACHA20POLY1305_NONCE_NBYTES         12
#define CCCHACHA20POLY1305_TAG_NBYTES           16

struct ccchacha20poly1305_info {
	uint8_t unused;
};

typedef struct {
	uint64_t poly1305[10];
	uint64_t aad_size;
	uint64_t text_size;
	uint8_t key[CCCHACHA20_KEY_NBYTES];
	uint8_t nonce[CCCHACHA20POLY1305_NONCE_NBYTES];
	uint32_t step;
	uint8_t stream[64];             /* of the block that the text ended in the middle of */
} ccchacha20poly1305_ctx;

/* A key, then for each message: a nonce, what is only authenticated, the text, the tag, a reset. */
const struct ccchacha20poly1305_info *ccchacha20poly1305_info(void);
int ccchacha20poly1305_init(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx,
    const uint8_t *key);
int ccchacha20poly1305_reset(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx);
int ccchacha20poly1305_setnonce(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, const uint8_t *nonce);
int ccchacha20poly1305_aad(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx,
    size_t size, const void *data);
int ccchacha20poly1305_encrypt(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, size_t size, const void *in, void *out);
int ccchacha20poly1305_finalize(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, uint8_t *tag);
int ccchacha20poly1305_decrypt(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, size_t size, const void *in, void *out);
int ccchacha20poly1305_verify(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, const uint8_t *tag);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCCHACHA20POLY1305_H_ */
