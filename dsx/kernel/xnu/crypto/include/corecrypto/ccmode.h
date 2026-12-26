/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCMODE_H_
#define _CORECRYPTO_CCMODE_H_

#include <corecrypto/cc.h>

#if defined(__cplusplus)
extern "C" {
#endif

/* A key that is ready for a mode, and what the mode carries from block to block. */
typedef struct { uint64_t word; } ccecb_ctx;
typedef struct { uint64_t word; } cccbc_ctx;
typedef struct { uint64_t word; } cccbc_iv;
typedef struct { uint64_t word; } ccgcm_ctx;
typedef struct { uint64_t word; } ccxts_ctx;
typedef struct { uint64_t word; } ccxts_tweak;

#define ccecb_ctx_decl(size, name)      ccecb_ctx name[cc_ctx_n(ccecb_ctx, size)]
#define cccbc_ctx_decl(size, name)      cccbc_ctx name[cc_ctx_n(cccbc_ctx, size)]
#define cccbc_iv_decl(size, name)       cccbc_iv name[cc_ctx_n(cccbc_iv, size)]
#define ccxts_ctx_decl(size, name)      ccxts_ctx name[cc_ctx_n(ccxts_ctx, size)]
#define ccxts_tweak_decl(size, name)    ccxts_tweak name[cc_ctx_n(ccxts_tweak, size)]

/* Functions give zero when they did it. `size` is a context's, in bytes. */

struct ccmode_ecb {
	size_t size;
	size_t block_size;
	int (*init)(const struct ccmode_ecb *mode, ccecb_ctx *ctx, size_t key_size, const void *key);
	int (*ecb)(const ccecb_ctx *ctx, size_t blocks, const void *in, void *out);
};

struct ccmode_cbc {
	size_t size;
	size_t block_size;
	int (*init)(const struct ccmode_cbc *mode, cccbc_ctx *ctx, size_t key_size, const void *key);
	int (*cbc)(const cccbc_ctx *ctx, cccbc_iv *iv, size_t blocks, const void *in, void *out);
};

int cccbc_init(const struct ccmode_cbc *mode, cccbc_ctx *ctx, size_t key_size, const void *key);
/* Without an `iv` it is zeros. */
int cccbc_set_iv(const struct ccmode_cbc *mode, cccbc_iv *ctx_iv, const void *iv);
int cccbc_update(const struct ccmode_cbc *mode, const cccbc_ctx *ctx, cccbc_iv *iv, size_t blocks,
    const void *in, void *out);

#define CCGCM_IV_NBYTES         12
#define CCGCM_BLOCK_NBYTES      16

struct ccmode_gcm {
	size_t size;
	bool encrypt;
};

/* A key, then for each message: an IV, what is only authenticated, the text, the tag, a reset. */
int ccgcm_init(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t key_size, const void *key);
int ccgcm_set_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t iv_size, const void *iv);
int ccgcm_aad(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t size, const void *data);
int ccgcm_update(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t size, const void *in,
    void *out);
/* When it decrypts, `tag` is the one that came with the message, and a wrong one is an error. */
int ccgcm_finalize(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t tag_size, void *tag);
int ccgcm_reset(const struct ccmode_gcm *mode, ccgcm_ctx *ctx);

/*
 * A key whose IVs the context makes itself (RFC 4106): the first 4 bytes of `iv` stay, and the
 * other 8 are a number. ccgcm_inc_iv() adds one to it, uses that IV and gives it out.
 */
int ccgcm_init_with_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t key_size,
    const void *key, const void *iv);
int ccgcm_inc_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, void *iv);

/* For the code that would encrypt swap files. Nothing implements it: its functions panic. */
struct ccmode_xts {
	size_t size;
	size_t tweak_size;
	int (*init)(const struct ccmode_xts *mode, ccxts_ctx *ctx, size_t key_size, const void *key,
	    const void *tweak_key);
	int (*set_tweak)(const ccxts_ctx *ctx, ccxts_tweak *tweak, const void *iv);
	void *(*xts)(const ccxts_ctx *ctx, ccxts_tweak *tweak, size_t blocks, const void *in, void *out);
};

/* As above: only the table's entry is here, which says its name when somebody calls it. */
struct ccmode_ctr {
	size_t size;
	size_t block_size;
	int (*init)(const struct ccmode_ctr *mode, void *ctx, size_t key_size, const void *key,
	    const void *iv);
};

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCMODE_H_ */
