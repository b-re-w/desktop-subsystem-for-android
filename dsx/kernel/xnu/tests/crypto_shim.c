/* SPDX-License-Identifier: Apache-2.0 */
/*
 * crypto/ as crypto_test.py calls it: one function for each thing, with the calls the kernel makes
 * for it. `piece` is how many bytes go in at a time, as a message comes in pieces of any length.
 */
#include <corecrypto/ccchacha20poly1305.h>
#include <corecrypto/ccdrbg.h>
#include <corecrypto/cchmac.h>
#include <corecrypto/ccmd5.h>
#include <corecrypto/ccmode.h>
#include <corecrypto/ccrsa.h>
#include <corecrypto/ccsha1.h>
#include <corecrypto/ccsha2.h>

#include "../crypto/dsx_crypto.h"

#define MIN(a, b)       ((a) < (b) ? (a) : (b))

static const struct ccdigest_info *
digest_of(int which)
{
	switch (which) {
	case 0: return ccmd5_di();
	case 1: return ccsha1_di();
	case 2: return ccsha256_di();
	case 3: return ccsha384_di();
	default: return ccsha512_di();
	}
}

/* As the kernel keeps MD5_CTX and SHA1_CTX: between two calls only these four things stay. */
void
shim_digest(int which, size_t size, const uint8_t *data, size_t piece, uint8_t *out)
{
	const struct ccdigest_info *di = digest_of(which);
	uint8_t block[128], state[64];
	uint64_t count;
	ccdigest_di_decl(di, ctx);

	ccdigest_init(di, ctx);
	for (size_t at = 0; at < size; at += piece) {
		count = ccdigest_nbits(di, ctx) / 8 + ccdigest_num(di, ctx);
		memcpy(block, ccdigest_data(di, ctx), di->block_size);
		memcpy(state, ccdigest_state_ccn(di, ctx), di->state_size);
		memset(ctx, 0xa5, sizeof(ctx));
		ccdigest_num(di, ctx) = (unsigned)(count % di->block_size);
		ccdigest_nbits(di, ctx) = (count - ccdigest_num(di, ctx)) * 8;
		memcpy(ccdigest_data(di, ctx), block, di->block_size);
		memcpy(ccdigest_state_ccn(di, ctx), state, di->state_size);
		ccdigest_update(di, ctx, MIN(piece, size - at), data + at);
	}
	ccdigest_final(di, ctx, out);
}

void
shim_hmac(int which, size_t key_size, const uint8_t *key, size_t size, const uint8_t *data,
    size_t piece, uint8_t *out)
{
	const struct ccdigest_info *di = digest_of(which);
	cchmac_di_decl(di, ctx);

	cchmac_init(di, ctx, key_size, key);
	for (size_t at = 0; at < size; at += piece) {
		cchmac_update(di, ctx, MIN(piece, size - at), data + at);
	}
	cchmac_final(di, ctx, out);
}

int
shim_cbc(int encrypt, size_t key_size, const uint8_t *key, const uint8_t *iv, size_t blocks,
    const uint8_t *in, uint8_t *out)
{
	const struct ccmode_cbc *cbc = encrypt ? &dsx_aes_cbc_encrypt : &dsx_aes_cbc_decrypt;
	cccbc_ctx_decl(cbc->size, ctx);
	cccbc_iv_decl(cbc->block_size, ctx_iv);

	if (cccbc_init(cbc, ctx, key_size, key) != 0) {
		return -1;
	}
	cccbc_set_iv(cbc, ctx_iv, iv);
	/* In two calls, the second going on from the first. */
	cccbc_update(cbc, ctx, ctx_iv, blocks / 2, in, out);
	return cccbc_update(cbc, ctx, ctx_iv, blocks - blocks / 2, in + blocks / 2 * 16,
	           out + blocks / 2 * 16);
}

/* Without an `iv` it makes one from `first_iv`, twice, and writes over that. */
int
shim_gcm(int encrypt, size_t key_size, const uint8_t *key, size_t iv_size, const uint8_t *iv,
    uint8_t *first_iv, size_t aad_size, const uint8_t *aad, size_t size, const uint8_t *in,
    size_t piece, uint8_t *out, size_t tag_size, uint8_t *tag)
{
	const struct ccmode_gcm *gcm = encrypt ? &dsx_aes_gcm_encrypt : &dsx_aes_gcm_decrypt;
	ccgcm_ctx ctx[cc_ctx_n(ccgcm_ctx, gcm->size)];
	int result;

	if (first_iv != NULL) {
		result = ccgcm_init_with_iv(gcm, ctx, key_size, key, first_iv);
		result |= ccgcm_reset(gcm, ctx);
		result |= ccgcm_inc_iv(gcm, ctx, first_iv);
		result |= ccgcm_reset(gcm, ctx);
		result |= ccgcm_inc_iv(gcm, ctx, first_iv);
	} else {
		result = ccgcm_init(gcm, ctx, key_size, key);
		result |= ccgcm_set_iv(gcm, ctx, iv_size, iv);
	}
	for (size_t at = 0; at < aad_size; at += piece) {
		result |= ccgcm_aad(gcm, ctx, MIN(piece, aad_size - at), aad + at);
	}
	for (size_t at = 0; at < size; at += piece) {
		result |= ccgcm_update(gcm, ctx, MIN(piece, size - at), in + at, out + at);
	}
	result |= ccgcm_finalize(gcm, ctx, tag_size, tag);
	/* What must not be done after the tag. */
	if (ccgcm_update(gcm, ctx, 1, in, out) == 0 || ccgcm_aad(gcm, ctx, 1, in) == 0) {
		return -2;
	}
	return result;
}

int
shim_chacha(int encrypt, const uint8_t *key, const uint8_t *nonce, size_t aad_size,
    const uint8_t *aad, size_t size, const uint8_t *in, size_t piece, uint8_t *out, uint8_t *tag)
{
	const struct ccchacha20poly1305_info *info = ccchacha20poly1305_info();
	ccchacha20poly1305_ctx ctx;
	int result = ccchacha20poly1305_init(info, &ctx, key);

	/* A message before it leaves nothing behind. */
	result |= ccchacha20poly1305_setnonce(info, &ctx, key);
	result |= ccchacha20poly1305_aad(info, &ctx, 3, key);
	result |= ccchacha20poly1305_reset(info, &ctx);
	result |= ccchacha20poly1305_setnonce(info, &ctx, nonce);
	for (size_t at = 0; at < aad_size; at += piece) {
		result |= ccchacha20poly1305_aad(info, &ctx, MIN(piece, aad_size - at), aad + at);
	}
	for (size_t at = 0; at < size; at += piece) {
		size_t now = MIN(piece, size - at);

		result |= encrypt ? ccchacha20poly1305_encrypt(info, &ctx, now, in + at, out + at) :
		    ccchacha20poly1305_decrypt(info, &ctx, now, in + at, out + at);
	}
	return result | (encrypt ? ccchacha20poly1305_finalize(info, &ctx, tag) :
	       ccchacha20poly1305_verify(info, &ctx, tag));
}

int
shim_des(int encrypt, size_t key_size, const uint8_t *key, size_t blocks, const uint8_t *in,
    uint8_t *out)
{
	const struct ccmode_ecb *ecb = key_size == 8 ?
	    (encrypt ? &dsx_des_ecb_encrypt : &dsx_des_ecb_decrypt) :
	    (encrypt ? &dsx_tdes_ecb_encrypt : &dsx_tdes_ecb_decrypt);
	ccecb_ctx_decl(ecb->size, ctx);

	return ecb->init(ecb, ctx, key_size, key) | ecb->ecb(ctx, blocks, in, out);
}

/* The rooms XNU has for the contexts (aes.h, des.h). */
int
shim_sizes(void)
{
	return dsx_aes_cbc_encrypt.size <= 280 && dsx_aes_cbc_decrypt.size <= 280 &&
	       dsx_des_ecb_encrypt.size <= 256 && dsx_des_ecb_decrypt.size <= 256 &&
	       dsx_tdes_ecb_encrypt.size <= 768 && dsx_tdes_ecb_decrypt.size <= 768;
}

/* 1 when the signature is the key's, 0 when not, less for an error. */
int
shim_rsa(size_t exponent_size, const uint8_t *exponent, size_t modulus_size,
    const uint8_t *modulus, size_t digest_size, const uint8_t *digest, size_t signature_size,
    const uint8_t *signature)
{
	ccrsa_pub_ctx_decl(ccn_sizeof(4096), key);
	bool valid = false;

	ccrsa_ctx_n(key) = ccn_nof(4096);
	if (ccrsa_make_pub(key, exponent_size, exponent, modulus_size, modulus) != 0) {
		return -1;
	}
	if (ccrsa_verify_pkcs1v15(key, CC_DIGEST_OID_SHA256, digest_size, digest, signature_size,
	    signature, &valid) != 0) {
		return -2;
	}
	return valid;
}

/* A seed, a request, new entropy, a request. */
int
shim_drbg(size_t entropy_size, const uint8_t *entropy, size_t nonce_size, const uint8_t *nonce,
    size_t personal_size, const uint8_t *personal, size_t size, uint8_t *out)
{
	const struct ccdrbg_nisthmac_custom custom = { .di = &ccsha256_ltc_di };
	struct ccdrbg_info info;
	struct ccdrbg_state state;

	ccdrbg_factory_nisthmac(&info, &custom);
	return ccdrbg_init(&info, &state, entropy_size, entropy, nonce_size, nonce, personal_size,
	           personal) |
	       ccdrbg_generate(&info, &state, size, out, 0, NULL) |
	       ccdrbg_reseed(&info, &state, entropy_size, entropy, nonce_size, nonce) |
	       ccdrbg_generate(&info, &state, size, out + size, 0, NULL);
}

uint64_t
shim_uniform(const uint8_t *key, uint64_t *block, uint64_t bound)
{
	struct dsx_stream stream = { .block = *block };
	uint64_t number;

	memcpy(stream.key, key, sizeof(stream.key));
	number = dsx_stream_uniform(&stream, bound);
	*block = stream.block;
	return number;
}
