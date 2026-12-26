/* SPDX-License-Identifier: Apache-2.0 */
/*
 * ChaCha20-Poly1305 (RFC 8439), by Monocypher. A message comes in pieces of any length here, which
 * the library's own function for the two together does not take.
 */
#include <monocypher.h>

#include <corecrypto/ccchacha20poly1305.h>

#include "dsx_crypto.h"

enum chacha_step { CHACHA_NONCE, CHACHA_AAD, CHACHA_ENCRYPT, CHACHA_DECRYPT, CHACHA_DONE };

_Static_assert(sizeof(crypto_poly1305_ctx) <= sizeof(((ccchacha20poly1305_ctx *)0)->poly1305),
    "ccchacha20poly1305.h has too little room");

/* The counter has 32 bits and its block 0 is the key of the tag. */
#define MOST_TEXT       (((uint64_t)UINT32_MAX) * 64)

static const struct ccchacha20poly1305_info the_info;

const struct ccchacha20poly1305_info *
ccchacha20poly1305_info(void)
{
	return &the_info;
}

static crypto_poly1305_ctx *
tag_of(ccchacha20poly1305_ctx *ctx)
{
	return (crypto_poly1305_ctx *)ctx->poly1305;
}

/* What is authenticated has zeros after it up to a multiple of 16. */
static void
pad(ccchacha20poly1305_ctx *ctx, uint64_t size)
{
	static const uint8_t zeros[16];

	crypto_poly1305_update(tag_of(ctx), zeros, -size % 16);
}

int
ccchacha20poly1305_init(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx,
    const uint8_t *key)
{
	memset(ctx, 0, sizeof(*ctx));
	memcpy(ctx->key, key, sizeof(ctx->key));
	return ccchacha20poly1305_reset(info, ctx);
}

int
ccchacha20poly1305_reset(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx)
{
	(void)info;
	ctx->aad_size = 0;
	ctx->text_size = 0;
	ctx->step = CHACHA_NONCE;
	cc_clear(sizeof(ctx->poly1305), ctx->poly1305);
	cc_clear(sizeof(ctx->stream), ctx->stream);
	return 0;
}

int
ccchacha20poly1305_setnonce(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, const uint8_t *nonce)
{
	uint8_t key[32];

	(void)info;
	if (ctx->step != CHACHA_NONCE) {
		return -1;
	}
	memcpy(ctx->nonce, nonce, sizeof(ctx->nonce));
	crypto_chacha20_ietf(key, NULL, sizeof(key), ctx->key, ctx->nonce, 0);
	crypto_poly1305_init(tag_of(ctx), key);
	cc_clear(sizeof(key), key);
	ctx->step = CHACHA_AAD;
	return 0;
}

int
ccchacha20poly1305_aad(const struct ccchacha20poly1305_info *info, ccchacha20poly1305_ctx *ctx,
    size_t size, const void *data)
{
	(void)info;
	if (ctx->step != CHACHA_AAD) {
		return -1;
	}
	crypto_poly1305_update(tag_of(ctx), data, size);
	ctx->aad_size += size;
	return 0;
}

static int
begin(ccchacha20poly1305_ctx *ctx, enum chacha_step step, size_t size)
{
	if (ctx->step == CHACHA_AAD) {
		pad(ctx, ctx->aad_size);
		ctx->step = step;
	}
	return ctx->step == step && size <= MOST_TEXT - ctx->text_size ? 0 : -1;
}

static void
apply(ccchacha20poly1305_ctx *ctx, size_t size, const uint8_t *in, uint8_t *out)
{
	size_t used = ctx->text_size % 64, whole;

	/* The block that the last piece ended in. */
	for (; used != 0 && used < 64 && size != 0; used++, size--, ctx->text_size++) {
		*out++ = *in++ ^ ctx->stream[used];
	}
	if (size == 0) {
		return;
	}
	whole = size - size % 64;
	crypto_chacha20_ietf(out, in, whole, ctx->key, ctx->nonce, (uint32_t)(1 + ctx->text_size / 64));
	ctx->text_size += whole;
	if (size == whole) {
		return;
	}
	crypto_chacha20_ietf(ctx->stream, NULL, sizeof(ctx->stream), ctx->key, ctx->nonce,
	    (uint32_t)(1 + ctx->text_size / 64));
	for (size_t i = whole; i < size; i++) {
		out[i] = in[i] ^ ctx->stream[i - whole];
	}
	ctx->text_size += size - whole;
}

int
ccchacha20poly1305_encrypt(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, size_t size, const void *in, void *out)
{
	(void)info;
	if (begin(ctx, CHACHA_ENCRYPT, size) != 0) {
		return -1;
	}
	apply(ctx, size, in, out);
	crypto_poly1305_update(tag_of(ctx), out, size);
	return 0;
}

int
ccchacha20poly1305_decrypt(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, size_t size, const void *in, void *out)
{
	(void)info;
	if (begin(ctx, CHACHA_DECRYPT, size) != 0) {
		return -1;
	}
	/* `out` may be `in`, so the text is authenticated before it is written over. */
	crypto_poly1305_update(tag_of(ctx), in, size);
	apply(ctx, size, in, out);
	return 0;
}

static int
finish(ccchacha20poly1305_ctx *ctx, enum chacha_step step, uint8_t *tag)
{
	uint8_t sizes[16];

	if (begin(ctx, step, 0) != 0) {
		return -1;
	}
	pad(ctx, ctx->text_size);
	for (int i = 0; i < 8; i++) {
		sizes[i] = (uint8_t)(ctx->aad_size >> (8 * i));
		sizes[8 + i] = (uint8_t)(ctx->text_size >> (8 * i));
	}
	crypto_poly1305_update(tag_of(ctx), sizes, sizeof(sizes));
	crypto_poly1305_final(tag_of(ctx), tag);
	ctx->step = CHACHA_DONE;
	return 0;
}

int
ccchacha20poly1305_finalize(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, uint8_t *tag)
{
	(void)info;
	return finish(ctx, CHACHA_ENCRYPT, tag);
}

int
ccchacha20poly1305_verify(const struct ccchacha20poly1305_info *info,
    ccchacha20poly1305_ctx *ctx, const uint8_t *tag)
{
	uint8_t ours[CCCHACHA20POLY1305_TAG_NBYTES];
	int result = finish(ctx, CHACHA_DECRYPT, ours);

	(void)info;
	if (result == 0) {
		result = crypto_verify16(ours, tag);
		cc_clear(sizeof(ours), ours);
	}
	return result;
}

void
dsx_stream_generate(struct dsx_stream *stream, void *out, size_t size)
{
	static const uint8_t nonce[8];

	/* It gives the number of the block after the last one it used. */
	stream->block = crypto_chacha20_djb(out, NULL, size, stream->key, nonce, stream->block);
}

uint64_t
dsx_stream_uniform(struct dsx_stream *stream, uint64_t bound)
{
	uint64_t number;

	if (bound == 0) {
		return 0;
	}
	/* The first 2^64 % bound numbers are left out: what is left is as many times `bound`. */
	do {
		dsx_stream_generate(stream, &number, sizeof(number));
	} while (number < -bound % bound);
	return number % bound;
}
