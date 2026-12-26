/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCDIGEST_H_
#define _CORECRYPTO_CCDIGEST_H_

#include <corecrypto/cc.h>

#if defined(__cplusplus)
extern "C" {
#endif

struct br_hash_class_;

struct ccdigest_info {
	size_t output_size;
	size_t state_size;
	size_t block_size;
	const struct br_hash_class_ *hash;
};

/*
 * A digest that is not finished, as an array of these:
 *
 *   [0]            how many bits of whole blocks it took in
 *   [1]            how many bytes wait for their block to be full
 *   [2] and on     the library's context: a pointer, the block, how many bytes it took in, and the
 *                  state
 *
 * The kernel reads and writes the first two, the block and the state, so that it can keep a digest
 * in a form of its own (MD5_CTX, SHA1_CTX).
 */
struct ccdigest_ctx {
	union {
		uint64_t number;
		uint8_t bytes[8];
	};
};
typedef struct ccdigest_ctx *ccdigest_ctx_t;

#define ccdigest_ctx_size(state_size, block_size) \
	(4 * sizeof(struct ccdigest_ctx) + (block_size) + cc_ctx_sizeof(struct ccdigest_ctx, state_size))
#define ccdigest_ctx_decl(state_size, block_size, name) \
	struct ccdigest_ctx name[cc_ctx_n(struct ccdigest_ctx, ccdigest_ctx_size(state_size, block_size))]
#define ccdigest_di_size(di)            ccdigest_ctx_size((di)->state_size, (di)->block_size)
#define ccdigest_di_decl(di, name)      ccdigest_ctx_decl((di)->state_size, (di)->block_size, name)

#define ccdigest_nbits(di, ctx)         ((ctx)[0].number)
#define ccdigest_num(di, ctx)           ((ctx)[1].number)
#define ccdigest_data(di, ctx)          (&(ctx)[3].bytes[0])
#define ccdigest_state_ccn(di, ctx)     (&(ctx)[4 + (di)->block_size / sizeof(struct ccdigest_ctx)].bytes[0])

void ccdigest_init(const struct ccdigest_info *di, ccdigest_ctx_t ctx);
void ccdigest_update(const struct ccdigest_info *di, ccdigest_ctx_t ctx, unsigned long size,
    const void *data);
void ccdigest_final(const struct ccdigest_info *di, ccdigest_ctx_t ctx, void *digest);
void ccdigest(const struct ccdigest_info *di, unsigned long size, const void *data, void *digest);

/* The DER form of the digest's name, with its tag and length (RFC 8017, B.1). */
#define CC_DIGEST_OID_SHA256    ((const uint8_t *)"\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x01")

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCDIGEST_H_ */
