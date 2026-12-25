/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What this layer has beside the functions the kernel calls by name: the entries of the table that
 * the kernel calls through (hosted/hosted_crypto.c).
 */
#ifndef _DSX_CRYPTO_H_
#define _DSX_CRYPTO_H_

#include <corecrypto/ccmode.h>

extern const struct ccmode_cbc dsx_aes_cbc_encrypt;
extern const struct ccmode_cbc dsx_aes_cbc_decrypt;
extern const struct ccmode_gcm dsx_aes_gcm_encrypt;
extern const struct ccmode_gcm dsx_aes_gcm_decrypt;
extern const struct ccmode_ecb dsx_des_ecb_encrypt;
extern const struct ccmode_ecb dsx_des_ecb_decrypt;
extern const struct ccmode_ecb dsx_tdes_ecb_encrypt;
extern const struct ccmode_ecb dsx_tdes_ecb_decrypt;

/* Not zero for the keys of NIST SP 800-67 that must not be used. */
int dsx_des_key_is_weak(void *key, unsigned long size);

/*
 * Random numbers that cost little, for the kernel to choose where memory comes from: the stream of
 * ChaCha20 under a random key. Each processor has its own, and uses it with preemption off.
 */
struct dsx_stream {
	uint8_t key[32];
	uint64_t block;
};
void dsx_stream_generate(struct dsx_stream *stream, void *out, size_t size);
/* A number below `bound`, each with the same chance. Zero for a bound of zero. */
uint64_t dsx_stream_uniform(struct dsx_stream *stream, uint64_t bound);

#endif /* _DSX_CRYPTO_H_ */
