/* SPDX-License-Identifier: Apache-2.0 */
/*
 * AES and DES, by BearSSL, in its code that uses no table: how long it takes says nothing of the
 * key. It uses general registers alone, which a kernel's code has to itself.
 */
#include <inner.h>

#include <corecrypto/ccaes.h>
#include <corecrypto/ccdes.h>

#include "dsx_crypto.h"

/* The library works in place. */
static void
in_place(void *out, const void *in, size_t size)
{
	if (out != in) {
		memmove(out, in, size);
	}
}

static bool
aes_key(size_t size)
{
	return size == 16 || size == 24 || size == 32;
}

static int
cbc_encrypt_init(const struct ccmode_cbc *mode, cccbc_ctx *ctx, size_t key_size, const void *key)
{
	(void)mode;
	if (!aes_key(key_size)) {
		return -1;
	}
	br_aes_ct64_cbcenc_init((br_aes_ct64_cbcenc_keys *)ctx, key, key_size);
	return 0;
}

static int
cbc_encrypt(const cccbc_ctx *ctx, cccbc_iv *iv, size_t blocks, const void *in, void *out)
{
	in_place(out, in, blocks * CCAES_BLOCK_SIZE);
	br_aes_ct64_cbcenc_run((const br_aes_ct64_cbcenc_keys *)ctx, iv, out,
	    blocks * CCAES_BLOCK_SIZE);
	return 0;
}

static int
cbc_decrypt_init(const struct ccmode_cbc *mode, cccbc_ctx *ctx, size_t key_size, const void *key)
{
	(void)mode;
	if (!aes_key(key_size)) {
		return -1;
	}
	br_aes_ct64_cbcdec_init((br_aes_ct64_cbcdec_keys *)ctx, key, key_size);
	return 0;
}

static int
cbc_decrypt(const cccbc_ctx *ctx, cccbc_iv *iv, size_t blocks, const void *in, void *out)
{
	in_place(out, in, blocks * CCAES_BLOCK_SIZE);
	br_aes_ct64_cbcdec_run((const br_aes_ct64_cbcdec_keys *)ctx, iv, out,
	    blocks * CCAES_BLOCK_SIZE);
	return 0;
}

const struct ccmode_cbc dsx_aes_cbc_encrypt = {
	.size = sizeof(br_aes_ct64_cbcenc_keys),
	.block_size = CCAES_BLOCK_SIZE,
	.init = cbc_encrypt_init,
	.cbc = cbc_encrypt,
};

const struct ccmode_cbc dsx_aes_cbc_decrypt = {
	.size = sizeof(br_aes_ct64_cbcdec_keys),
	.block_size = CCAES_BLOCK_SIZE,
	.init = cbc_decrypt_init,
	.cbc = cbc_decrypt,
};

int
cccbc_init(const struct ccmode_cbc *mode, cccbc_ctx *ctx, size_t key_size, const void *key)
{
	return mode->init(mode, ctx, key_size, key);
}

int
cccbc_set_iv(const struct ccmode_cbc *mode, cccbc_iv *ctx_iv, const void *iv)
{
	if (iv != NULL) {
		memcpy(ctx_iv, iv, mode->block_size);
	} else {
		memset(ctx_iv, 0, mode->block_size);
	}
	return 0;
}

int
cccbc_update(const struct ccmode_cbc *mode, const cccbc_ctx *ctx, cccbc_iv *iv, size_t blocks,
    const void *in, void *out)
{
	return mode->cbc(ctx, iv, blocks, in, out);
}

/* What may come next in a message. */
enum gcm_step { GCM_IV, GCM_AAD, GCM_TEXT, GCM_DONE };

struct gcm {
	br_aes_ct64_ctr_keys key;
	br_gcm_context gcm;
	uint8_t iv[CCGCM_IV_NBYTES];
	enum gcm_step step;
};

const struct ccmode_gcm dsx_aes_gcm_encrypt = { .size = sizeof(struct gcm), .encrypt = true };
const struct ccmode_gcm dsx_aes_gcm_decrypt = { .size = sizeof(struct gcm), .encrypt = false };

int
ccgcm_init(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t key_size, const void *key)
{
	struct gcm *gcm = (struct gcm *)ctx;

	(void)mode;
	if (!aes_key(key_size)) {
		return -1;
	}
	memset(gcm, 0, sizeof(*gcm));
	br_aes_ct64_ctr_init(&gcm->key, key, key_size);
	br_gcm_init(&gcm->gcm, &gcm->key.vtable, br_ghash_ctmul64);
	gcm->step = GCM_IV;
	return 0;
}

int
ccgcm_init_with_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t key_size,
    const void *key, const void *iv)
{
	int result = ccgcm_init(mode, ctx, key_size, key);

	if (result == 0) {
		memcpy(((struct gcm *)ctx)->iv, iv, CCGCM_IV_NBYTES);
	}
	return result;
}

int
ccgcm_set_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t iv_size, const void *iv)
{
	struct gcm *gcm = (struct gcm *)ctx;

	(void)mode;
	if (gcm->step != GCM_IV || iv_size == 0) {
		return -1;
	}
	br_gcm_reset(&gcm->gcm, iv, iv_size);
	gcm->step = GCM_AAD;
	return 0;
}

int
ccgcm_inc_iv(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, void *iv)
{
	struct gcm *gcm = (struct gcm *)ctx;

	if (gcm->step != GCM_IV) {
		return -1;
	}
	br_enc64be(&gcm->iv[4], br_dec64be(&gcm->iv[4]) + 1);
	memcpy(iv, gcm->iv, CCGCM_IV_NBYTES);
	return ccgcm_set_iv(mode, ctx, CCGCM_IV_NBYTES, gcm->iv);
}

int
ccgcm_aad(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t size, const void *data)
{
	struct gcm *gcm = (struct gcm *)ctx;

	(void)mode;
	if (gcm->step != GCM_AAD) {
		return -1;
	}
	if (size != 0) {
		br_gcm_aad_inject(&gcm->gcm, data, size);
	}
	return 0;
}

/* The text begins, if it did not. */
static int
gcm_text(struct gcm *gcm)
{
	if (gcm->step == GCM_AAD) {
		br_gcm_flip(&gcm->gcm);
		gcm->step = GCM_TEXT;
	}
	return gcm->step == GCM_TEXT ? 0 : -1;
}

int
ccgcm_update(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t size, const void *in,
    void *out)
{
	struct gcm *gcm = (struct gcm *)ctx;

	if (gcm_text(gcm) != 0) {
		return -1;
	}
	if (size != 0) {
		in_place(out, in, size);
		br_gcm_run(&gcm->gcm, mode->encrypt, out, size);
	}
	return 0;
}

int
ccgcm_finalize(const struct ccmode_gcm *mode, ccgcm_ctx *ctx, size_t tag_size, void *tag)
{
	struct gcm *gcm = (struct gcm *)ctx;
	uint8_t whole[CCGCM_BLOCK_NBYTES];
	int result = 0;

	if (tag_size == 0 || tag_size > sizeof(whole) || gcm_text(gcm) != 0) {
		return -1;
	}
	br_gcm_get_tag(&gcm->gcm, whole);
	gcm->step = GCM_DONE;
	if (mode->encrypt) {
		memcpy(tag, whole, tag_size);
	} else if (cc_cmp_safe(tag_size, whole, tag) != 0) {
		result = -1;
	}
	cc_clear(sizeof(whole), whole);
	return result;
}

int
ccgcm_reset(const struct ccmode_gcm *mode, ccgcm_ctx *ctx)
{
	(void)mode;
	((struct gcm *)ctx)->step = GCM_IV;
	return 0;
}

/* One schedule for DES, three for Triple DES. */
struct des {
	unsigned schedules;
	uint32_t words[];
};
#define DES_SCHEDULE            32
#define DES_SIZE(schedules)     (sizeof(struct des) + (schedules) * DES_SCHEDULE * sizeof(uint32_t))

/* The library's keys for CBC have the schedules in the order that each direction uses them. */
static int
des_encrypt_init(const struct ccmode_ecb *mode, ccecb_ctx *ctx, size_t key_size, const void *key)
{
	struct des *des = (struct des *)ctx;
	br_des_ct_cbcenc_keys keys;

	if (key_size != (mode->size == DES_SIZE(1) ? 1 : 3) * CCDES_KEY_SIZE) {
		return -1;
	}
	br_des_ct_cbcenc_init(&keys, key, key_size);
	des->schedules = keys.num_rounds;
	memcpy(des->words, keys.skey, mode->size - sizeof(*des));
	cc_clear(sizeof(keys), &keys);
	return 0;
}

static int
des_decrypt_init(const struct ccmode_ecb *mode, ccecb_ctx *ctx, size_t key_size, const void *key)
{
	struct des *des = (struct des *)ctx;
	br_des_ct_cbcdec_keys keys;

	if (key_size != (mode->size == DES_SIZE(1) ? 1 : 3) * CCDES_KEY_SIZE) {
		return -1;
	}
	br_des_ct_cbcdec_init(&keys, key, key_size);
	des->schedules = keys.num_rounds;
	memcpy(des->words, keys.skey, mode->size - sizeof(*des));
	cc_clear(sizeof(keys), &keys);
	return 0;
}

static int
des_ecb(const ccecb_ctx *ctx, size_t blocks, const void *in, void *out)
{
	const struct des *des = (const struct des *)ctx;
	uint32_t expanded[3 * 3 * DES_SCHEDULE];
	uint8_t *block = out;

	in_place(out, in, blocks * CCDES_BLOCK_SIZE);
	br_des_ct_skey_expand(expanded, des->schedules, des->words);
	for (; blocks != 0; blocks--, block += CCDES_BLOCK_SIZE) {
		br_des_ct_process_block(des->schedules, expanded, block);
	}
	cc_clear(sizeof(expanded), expanded);
	return 0;
}

const struct ccmode_ecb dsx_des_ecb_encrypt = {
	.size = DES_SIZE(1), .block_size = CCDES_BLOCK_SIZE, .init = des_encrypt_init, .ecb = des_ecb,
};
const struct ccmode_ecb dsx_des_ecb_decrypt = {
	.size = DES_SIZE(1), .block_size = CCDES_BLOCK_SIZE, .init = des_decrypt_init, .ecb = des_ecb,
};
const struct ccmode_ecb dsx_tdes_ecb_encrypt = {
	.size = DES_SIZE(3), .block_size = CCDES_BLOCK_SIZE, .init = des_encrypt_init, .ecb = des_ecb,
};
const struct ccmode_ecb dsx_tdes_ecb_decrypt = {
	.size = DES_SIZE(3), .block_size = CCDES_BLOCK_SIZE, .init = des_decrypt_init, .ecb = des_ecb,
};

int
dsx_des_key_is_weak(void *key, unsigned long size)
{
	/* The lowest bit of each byte is its parity, and is not looked at. */
	static const uint8_t weak[][CCDES_KEY_SIZE] = {
		{ 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01 },
		{ 0xfe, 0xfe, 0xfe, 0xfe, 0xfe, 0xfe, 0xfe, 0xfe },
		{ 0xe0, 0xe0, 0xe0, 0xe0, 0xf1, 0xf1, 0xf1, 0xf1 },
		{ 0x1f, 0x1f, 0x1f, 0x1f, 0x0e, 0x0e, 0x0e, 0x0e },
		{ 0x01, 0x1f, 0x01, 0x1f, 0x01, 0x0e, 0x01, 0x0e },
		{ 0x1f, 0x01, 0x1f, 0x01, 0x0e, 0x01, 0x0e, 0x01 },
		{ 0x01, 0xe0, 0x01, 0xe0, 0x01, 0xf1, 0x01, 0xf1 },
		{ 0xe0, 0x01, 0xe0, 0x01, 0xf1, 0x01, 0xf1, 0x01 },
		{ 0x01, 0xfe, 0x01, 0xfe, 0x01, 0xfe, 0x01, 0xfe },
		{ 0xfe, 0x01, 0xfe, 0x01, 0xfe, 0x01, 0xfe, 0x01 },
		{ 0x1f, 0xe0, 0x1f, 0xe0, 0x0e, 0xf1, 0x0e, 0xf1 },
		{ 0xe0, 0x1f, 0xe0, 0x1f, 0xf1, 0x0e, 0xf1, 0x0e },
		{ 0x1f, 0xfe, 0x1f, 0xfe, 0x0e, 0xfe, 0x0e, 0xfe },
		{ 0xfe, 0x1f, 0xfe, 0x1f, 0xfe, 0x0e, 0xfe, 0x0e },
		{ 0xe0, 0xfe, 0xe0, 0xfe, 0xf1, 0xfe, 0xf1, 0xfe },
		{ 0xfe, 0xe0, 0xfe, 0xe0, 0xfe, 0xf1, 0xfe, 0xf1 },
	};
	const uint8_t *bytes = key;
	int found = 0;

	if (size != CCDES_KEY_SIZE) {
		return -1;
	}
	for (size_t i = 0; i < sizeof(weak) / sizeof(weak[0]); i++) {
		uint8_t difference = 0;

		for (size_t j = 0; j < CCDES_KEY_SIZE; j++) {
			difference |= (bytes[j] ^ weak[i][j]) & 0xfe;
		}
		found |= difference == 0;
	}
	return found;
}
