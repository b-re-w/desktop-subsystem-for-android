/* SPDX-License-Identifier: Apache-2.0 */
/* Digests, HMAC and the generator made of it, by BearSSL. */
#include <bearssl_hash.h>
#include <bearssl_hmac.h>
#include <bearssl_rand.h>

#include <corecrypto/ccdigest.h>
#include <corecrypto/ccdrbg.h>
#include <corecrypto/cchmac.h>
#include <corecrypto/ccmd5.h>
#include <corecrypto/ccsha1.h>
#include <corecrypto/ccsha2.h>

void
cc_clear(size_t size, void *data)
{
	memset(data, 0, size);
	__asm__ volatile ("" : : "r"(data) : "memory");
}

int
cc_cmp_safe(size_t size, const void *a, const void *b)
{
	const volatile uint8_t *x = a, *y = b;
	uint8_t difference = 0;

	for (size_t i = 0; i < size; i++) {
		difference |= x[i] ^ y[i];
	}
	return difference;
}

/* The library's context is where ccdigest.h says that its parts are. */
#define DIGEST_IS(context, state, block) \
	_Static_assert(offsetof(context, buf) == 8, "the block is not after the pointer"); \
	_Static_assert(offsetof(context, count) == 8 + (block), "the count is not after the block"); \
	_Static_assert(offsetof(context, val) == 16 + (block), "the state is not after the count"); \
	_Static_assert(sizeof(((context *)0)->val) == (state), "the state has another size"); \
	_Static_assert(sizeof(context) + 16 <= ccdigest_ctx_size(state, block), "the context does not fit")

DIGEST_IS(br_md5_context, CCMD5_STATE_SIZE, CCMD5_BLOCK_SIZE);
DIGEST_IS(br_sha1_context, CCSHA1_STATE_SIZE, CCSHA1_BLOCK_SIZE);
DIGEST_IS(br_sha256_context, CCSHA256_STATE_SIZE, CCSHA256_BLOCK_SIZE);
DIGEST_IS(br_sha384_context, CCSHA384_STATE_SIZE, CCSHA384_BLOCK_SIZE);
DIGEST_IS(br_sha512_context, CCSHA512_STATE_SIZE, CCSHA512_BLOCK_SIZE);

#define DIGEST(name, NAME, class) \
	const struct ccdigest_info name = { \
	        .output_size = NAME ## _OUTPUT_SIZE, \
	        .state_size = NAME ## _STATE_SIZE, \
	        .block_size = NAME ## _BLOCK_SIZE, \
	        .hash = &class, \
	}

static DIGEST(md5, CCMD5, br_md5_vtable);
static DIGEST(sha1, CCSHA1, br_sha1_vtable);
DIGEST(ccsha256_ltc_di, CCSHA256, br_sha256_vtable);
DIGEST(ccsha384_ltc_di, CCSHA384, br_sha384_vtable);
DIGEST(ccsha512_ltc_di, CCSHA512, br_sha512_vtable);

const struct ccdigest_info *
ccmd5_di(void)
{
	return &md5;
}

const struct ccdigest_info *
ccsha1_di(void)
{
	return &sha1;
}

const struct ccdigest_info *
ccsha256_di(void)
{
	return &ccsha256_ltc_di;
}

const struct ccdigest_info *
ccsha384_di(void)
{
	return &ccsha384_ltc_di;
}

const struct ccdigest_info *
ccsha512_di(void)
{
	return &ccsha512_ltc_di;
}

/*
 * The library's context in the kernel's, with the two things in it that the kernel does not know:
 * which digest it is and how much it took in.
 */
static br_hash_compat_context *
library(const struct ccdigest_info *di, ccdigest_ctx_t ctx)
{
	br_hash_compat_context *context = (br_hash_compat_context *)&ctx[2];

	context->vtable = di->hash;
	ctx[3 + di->block_size / sizeof(*ctx)].number =
	    ccdigest_nbits(di, ctx) / 8 + ccdigest_num(di, ctx);
	return context;
}

void
ccdigest_init(const struct ccdigest_info *di, ccdigest_ctx_t ctx)
{
	/* The library leaves the block as it was, and the kernel copies it. */
	memset(ctx, 0, ccdigest_di_size(di));
	di->hash->init((const br_hash_class **)&ctx[2]);
}

void
ccdigest_update(const struct ccdigest_info *di, ccdigest_ctx_t ctx, unsigned long size,
    const void *data)
{
	uint64_t count = ccdigest_nbits(di, ctx) / 8 + ccdigest_num(di, ctx) + size;

	if (size == 0) {
		return;
	}
	di->hash->update(&library(di, ctx)->vtable, data, size);
	ccdigest_num(di, ctx) = count % di->block_size;
	ccdigest_nbits(di, ctx) = (count - count % di->block_size) * 8;
}

void
ccdigest_final(const struct ccdigest_info *di, ccdigest_ctx_t ctx, void *digest)
{
	di->hash->out(&library(di, ctx)->vtable, digest);
}

void
ccdigest(const struct ccdigest_info *di, unsigned long size, const void *data, void *digest)
{
	ccdigest_di_decl(di, ctx);

	ccdigest_init(di, ctx);
	ccdigest_update(di, ctx, size, data);
	ccdigest_final(di, ctx, digest);
	cc_clear(sizeof(ctx), ctx);
}

_Static_assert(sizeof(br_hmac_context) == CCHMAC_CTX_SIZE, "cchmac.h has another size");

void
cchmac_init(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned long key_size,
    const void *key)
{
	br_hmac_key_context ready;

	br_hmac_key_init(&ready, di->hash, key, key_size);
	br_hmac_init((br_hmac_context *)ctx, &ready, 0);
	cc_clear(sizeof(ready), &ready);
}

void
cchmac_update(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned long size,
    const void *data)
{
	(void)di;
	br_hmac_update((br_hmac_context *)ctx, data, size);
}

void
cchmac_final(const struct ccdigest_info *di, cchmac_ctx_t ctx, unsigned char *mac)
{
	(void)di;
	br_hmac_out((br_hmac_context *)ctx, mac);
}

void
cchmac(const struct ccdigest_info *di, unsigned long key_size, const void *key,
    unsigned long size, const void *data, unsigned char *mac)
{
	cchmac_di_decl(di, ctx);

	cchmac_init(di, ctx, key_size, key);
	cchmac_update(di, ctx, size, data);
	cchmac_final(di, ctx, mac);
	cc_clear(sizeof(ctx), ctx);
}

_Static_assert(sizeof(br_hmac_drbg_context) == sizeof(struct ccdrbg_state),
    "ccdrbg.h has another size");

void
ccdrbg_factory_nisthmac(struct ccdrbg_info *info, const struct ccdrbg_nisthmac_custom *custom)
{
	info->size = sizeof(struct ccdrbg_state);
	info->di = custom->di;
}

/* The standard takes the parts of a seed one after the other, and the library takes a seed. */
struct seed {
	size_t size;
	uint8_t bytes[256];
};

static int
add(struct seed *seed, size_t size, const void *data)
{
	if (size > sizeof(seed->bytes) - seed->size) {
		return CCDRBG_STATUS_ERROR;
	}
	if (size != 0) {
		memcpy(&seed->bytes[seed->size], data, size);
		seed->size += size;
	}
	return CCDRBG_STATUS_OK;
}

int
ccdrbg_init(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t entropy_size, const void *entropy, size_t nonce_size, const void *nonce,
    size_t personal_size, const void *personal)
{
	struct seed seed = { 0 };
	int result = CCDRBG_STATUS_ERROR;

	/* The standard's least for 128 bits of strength. */
	if (entropy_size >= 16 && add(&seed, entropy_size, entropy) == CCDRBG_STATUS_OK &&
	    add(&seed, nonce_size, nonce) == CCDRBG_STATUS_OK &&
	    add(&seed, personal_size, personal) == CCDRBG_STATUS_OK) {
		br_hmac_drbg_init((br_hmac_drbg_context *)state, info->di->hash, seed.bytes, seed.size);
		result = CCDRBG_STATUS_OK;
	}
	cc_clear(sizeof(seed), &seed);
	return result;
}

int
ccdrbg_reseed(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t entropy_size, const void *entropy, size_t additional_size, const void *additional)
{
	struct seed seed = { 0 };
	int result = CCDRBG_STATUS_ERROR;

	(void)info;
	if (entropy_size != 0 && add(&seed, entropy_size, entropy) == CCDRBG_STATUS_OK &&
	    add(&seed, additional_size, additional) == CCDRBG_STATUS_OK) {
		br_hmac_drbg_update((br_hmac_drbg_context *)state, seed.bytes, seed.size);
		result = CCDRBG_STATUS_OK;
	}
	cc_clear(sizeof(seed), &seed);
	return result;
}

int
ccdrbg_generate(const struct ccdrbg_info *info, struct ccdrbg_state *state,
    size_t size, void *out, size_t additional_size, const void *additional)
{
	(void)info;
	(void)additional;
	/* The standard's most for one request. Nothing here gives additional input. */
	if (size > 65536 || additional_size != 0) {
		return CCDRBG_STATUS_ERROR;
	}
	br_hmac_drbg_generate((br_hmac_drbg_context *)state, out, size);
	return CCDRBG_STATUS_OK;
}
