/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What a kernel extension of Apple's registers on a real machine, and Apple does not let be handed
 * on: the table of cryptographic functions the kernel calls through, and its random generator.
 * The cryptography is that of dsx/kernel/xnu/crypto.
 */
#include <i386/mp.h>
#include <kern/debug.h>
#include <kern/locks.h>
#include <kern/startup.h>
#include <libkern/crypto/register_crypto.h>
#include <libkern/section_keywords.h>
#include <machine/atomic.h>
#include <machine/machine_routines.h>
#include <prng/random.h>
#include <string.h>
#include <sys/random.h>

#include <corecrypto/ccchacha20poly1305.h>
#include <corecrypto/ccdrbg.h>
#include <corecrypto/cchmac.h>
#include <corecrypto/cckprng.h>
#include <corecrypto/ccmd5.h>
#include <corecrypto/ccmode.h>
#include <corecrypto/ccrng.h>
#include <corecrypto/ccrsa.h>
#include <corecrypto/ccsha1.h>
#include <corecrypto/ccsha2.h>

#include <hosted/dsx_crypto.h>

/*
 * The generator: one that takes the entropy in, and one for each processor that the numbers come
 * from, so that processors do not wait for each other. A processor's own takes 32 bytes of the
 * first when that took something in since. The first seed is the host's random numbers
 * (hosted_start.c), and what the kernel gathers from its interrupts is added to it.
 *
 * Interrupts are off while a lock is held: an interrupt may ask for a random number.
 */
struct generator {
	lck_spin_t lock;
	uint64_t seeds;                 /* which seed of the first it has, and 0 for none */
	struct ccdrbg_state state;
} __attribute__((aligned(64)));

struct cckprng_ctx {
	struct generator first;
	cckprng_getentropy getentropy;
	void *argument;
	struct generator processor[MAX_CPUS];
};

LCK_GRP_DECLARE(hosted_prng_group, "hosted prng");
static struct cckprng_ctx hosted_prng;
static struct ccdrbg_info drbg;

static boolean_t
generator_lock(struct generator *generator)
{
	boolean_t enabled = ml_set_interrupts_enabled(FALSE);

	lck_spin_lock(&generator->lock);
	return enabled;
}

static void
generator_unlock(struct generator *generator, boolean_t enabled)
{
	lck_spin_unlock(&generator->lock);
	ml_set_interrupts_enabled(enabled);
}

static void
prng_seed(struct cckprng_ctx *ctx, size_t size, const void *seed)
{
	boolean_t enabled = generator_lock(&ctx->first);

	if (ccdrbg_reseed(&drbg, &ctx->first.state, size, seed, 0, NULL) != CCDRBG_STATUS_OK) {
		panic("the random generator refused a seed of %zu bytes", size);
	}
	os_atomic_store(&ctx->first.seeds, ctx->first.seeds + 1, relaxed);
	generator_unlock(&ctx->first, enabled);
}

static void
prng_init(struct cckprng_ctx *ctx, unsigned generators, size_t seed_size, const void *seed,
    size_t nonce_size, const void *nonce, cckprng_getentropy getentropy, void *argument)
{
	const struct ccdrbg_nisthmac_custom custom = { .di = &ccsha256_ltc_di };

	if (generators > MAX_CPUS) {
		panic("a random generator for %u processors", generators);
	}
	ccdrbg_factory_nisthmac(&drbg, &custom);
	lck_spin_init(&ctx->first.lock, &hosted_prng_group, LCK_ATTR_NULL);
	for (unsigned i = 0; i < generators; i++) {
		lck_spin_init(&ctx->processor[i].lock, &hosted_prng_group, LCK_ATTR_NULL);
	}
	ctx->getentropy = getentropy;
	ctx->argument = argument;
	if (ccdrbg_init(&drbg, &ctx->first.state, seed_size, seed, nonce_size, nonce, 0, NULL) !=
	    CCDRBG_STATUS_OK) {
		panic("the random generator refused its first seed of %zu bytes", seed_size);
	}
	ctx->first.seeds = 1;
}

/* The processor's lock is held. */
static void
generator_seed(struct cckprng_ctx *ctx, struct generator *generator, unsigned index)
{
	uint8_t seed[32];
	bool started = generator->seeds != 0;
	int result;

	lck_spin_lock(&ctx->first.lock);
	result = ccdrbg_generate(&drbg, &ctx->first.state, sizeof(seed), seed, 0, NULL);
	generator->seeds = ctx->first.seeds;
	lck_spin_unlock(&ctx->first.lock);
	if (result == CCDRBG_STATUS_OK && started) {
		result = ccdrbg_reseed(&drbg, &generator->state, sizeof(seed), seed, 0, NULL);
	} else if (result == CCDRBG_STATUS_OK) {
		result = ccdrbg_init(&drbg, &generator->state, sizeof(seed), seed, sizeof(index), &index,
		    0, NULL);
	}
	cc_clear(sizeof(seed), seed);
	if (result != CCDRBG_STATUS_OK) {
		panic("processor %u has no random generator", index);
	}
}

static void
prng_initgen(struct cckprng_ctx *ctx, unsigned index)
{
	struct generator *generator = &ctx->processor[index];
	boolean_t enabled = generator_lock(generator);

	generator_seed(ctx, generator, index);
	generator_unlock(generator, enabled);
}

static void
prng_refresh(struct cckprng_ctx *ctx)
{
	uint8_t entropy[CCSHA512_OUTPUT_SIZE];
	size_t size = sizeof(entropy);

	/* It gives nothing until enough was gathered, and less than nothing when that is no good. */
	if (ctx->getentropy(&size, entropy, ctx->argument) > 0 && size != 0) {
		prng_seed(ctx, size, entropy);
	}
	cc_clear(sizeof(entropy), entropy);
}

static void
prng_generate(struct cckprng_ctx *ctx, unsigned index, size_t size, void *out)
{
	struct generator *generator = &ctx->processor[index];
	boolean_t enabled = generator_lock(generator);
	int result;

	if (generator->seeds != os_atomic_load(&ctx->first.seeds, relaxed)) {
		generator_seed(ctx, generator, index);
	}
	result = ccdrbg_generate(&drbg, &generator->state, size, out, 0, NULL);
	generator_unlock(generator, enabled);
	if (result != CCDRBG_STATUS_OK) {
		panic("the random generator refused %zu bytes", size);
	}
}

static const struct cckprng_funcs hosted_prng_functions = {
	.init_with_getentropy = prng_init,
	.initgen = prng_initgen,
	.reseed = prng_seed,
	.refresh = prng_refresh,
	.generate = prng_generate,
};

static int
rng_generate(__unused struct ccrng_state *rng, size_t size, void *out)
{
	for (uint8_t *next = out; size != 0;) {
		u_int now = size < 4096 ? (u_int)size : 4096;

		read_random(next, now);
		next += now;
		size -= now;
	}
	return 0;
}

static struct ccrng_state *
rng(int *error)
{
	static struct ccrng_state state = { .generate = rng_generate };

	*error = 0;
	return &state;
}

_Static_assert(sizeof(struct dsx_stream) <= CRYPTO_RANDOM_MAX_CTX_SIZE, "too large for the kernel");

static size_t
stream_size(void)
{
	return sizeof(struct dsx_stream);
}

static void
stream_init(crypto_random_ctx_t ctx)
{
	struct dsx_stream *stream = ctx;

	stream->block = 0;
	read_random(stream->key, sizeof(stream->key));
}

static void
stream_generate(crypto_random_ctx_t ctx, void *random, size_t size)
{
	dsx_stream_generate(ctx, random, size);
}

static void
stream_uniform(crypto_random_ctx_t ctx, uint64_t bound, uint64_t *random)
{
	*random = dsx_stream_uniform(ctx, bound);
}

static int
chacha20poly1305_no_incnonce(__unused const struct ccchacha20poly1305_info *info,
    __unused ccchacha20poly1305_ctx *ctx, __unused uint8_t *nonce)
{
	panic("dsx: ChaCha20-Poly1305 with a nonce that it counts itself is not implemented");
}

static const struct ccchacha20poly1305_fns chacha20poly1305 = {
	.info = ccchacha20poly1305_info,
	.init = ccchacha20poly1305_init,
	.reset = ccchacha20poly1305_reset,
	.setnonce = ccchacha20poly1305_setnonce,
	.incnonce = chacha20poly1305_no_incnonce,
	.aad = ccchacha20poly1305_aad,
	.encrypt = ccchacha20poly1305_encrypt,
	.finalize = ccchacha20poly1305_finalize,
	.decrypt = ccchacha20poly1305_decrypt,
	.verify = ccchacha20poly1305_verify,
};

/*
 * What no file of the kernel calls has an entry too, which says its name and stops the kernel:
 * a mode does when a key is given to it, and a function when it is called.
 */
#define MISSING_FUNCTION(result, name, ...) \
	static result \
	missing_ ## name(__VA_ARGS__) \
	{ \
	        panic("dsx: %s is not implemented, and the kernel called it", #name); \
	}

#define MISSING_MODE(kind, context, name) \
	static int \
	missing_ ## name ## _init(const struct ccmode_ ## kind *mode, context *ctx, size_t key_size, \
	    const void *key) \
	{ \
	        panic("dsx: %s is not implemented, and the kernel gave it a key", #name); \
	} \
	static const struct ccmode_ ## kind missing_ ## name = { \
	        .block_size = 16, \
	        .init = missing_ ## name ## _init, \
	}

MISSING_MODE(ecb, ccecb_ctx, ccaes_ecb_encrypt);
MISSING_MODE(ecb, ccecb_ctx, ccaes_ecb_decrypt);
MISSING_MODE(cbc, cccbc_ctx, ccdes_cbc_encrypt);
MISSING_MODE(cbc, cccbc_ctx, ccdes_cbc_decrypt);
MISSING_MODE(cbc, cccbc_ctx, cctdes_cbc_encrypt);
MISSING_MODE(cbc, cccbc_ctx, cctdes_cbc_decrypt);

MISSING_FUNCTION(int, ccaes_ctr_crypt_init, const struct ccmode_ctr *mode, void *ctx,
    size_t key_size, const void *key, const void *iv)
static const struct ccmode_ctr missing_ccaes_ctr_crypt = { .init = missing_ccaes_ctr_crypt_init };

MISSING_FUNCTION(int, ccaes_xts_init, const struct ccmode_xts *mode, ccxts_ctx *ctx,
    size_t key_size, const void *key, const void *tweak_key)
MISSING_FUNCTION(int, ccaes_xts_set_tweak, const ccxts_ctx *ctx, ccxts_tweak *tweak,
    const void *iv)
MISSING_FUNCTION(void *, ccaes_xts, const ccxts_ctx *ctx, ccxts_tweak *tweak, size_t blocks,
    const void *in, void *out)
/* The kernel makes room for a tweak before it calls, so it has a size. */
static const struct ccmode_xts missing_ccaes_xts_mode = {
	.size = 16,
	.tweak_size = 16,
	.init = missing_ccaes_xts_init,
	.set_tweak = missing_ccaes_xts_set_tweak,
	.xts = missing_ccaes_xts,
};

MISSING_FUNCTION(void, ccdes_key_set_odd_parity, void *key, unsigned long size)
MISSING_FUNCTION(size_t, ccpad_cts3_encrypt, const struct ccmode_cbc *cbc, cccbc_ctx *key,
    cccbc_iv *iv, size_t size, const void *in, void *out)
MISSING_FUNCTION(size_t, ccpad_cts3_decrypt, const struct ccmode_cbc *cbc, cccbc_ctx *key,
    cccbc_iv *iv, size_t size, const void *in, void *out)
MISSING_FUNCTION(size_t, digest_ctx_size, crypto_digest_alg_t alg)
MISSING_FUNCTION(void, digest_init, crypto_digest_alg_t alg, void *ctx, size_t ctx_size)
MISSING_FUNCTION(void, digest_update, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    const void *data, size_t data_size)
MISSING_FUNCTION(void, digest_final, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    void *digest, size_t digest_size)
MISSING_FUNCTION(void, digest, crypto_digest_alg_t alg, const void *data, size_t data_size,
    void *digest, size_t digest_size)
MISSING_FUNCTION(size_t, hmac_ctx_size, crypto_digest_alg_t alg)
MISSING_FUNCTION(void, hmac_init, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    const void *key, size_t key_size)
MISSING_FUNCTION(void, hmac_update, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    const void *data, size_t data_size)
MISSING_FUNCTION(void, hmac_final_generate, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    void *tag, size_t tag_size)
MISSING_FUNCTION(bool, hmac_final_verify, crypto_digest_alg_t alg, void *ctx, size_t ctx_size,
    const void *tag, size_t tag_size)
MISSING_FUNCTION(void, hmac_generate, crypto_digest_alg_t alg, const void *key, size_t key_size,
    const void *data, size_t data_size, void *tag, size_t tag_size)
MISSING_FUNCTION(bool, hmac_verify, crypto_digest_alg_t alg, const void *key, size_t key_size,
    const void *data, size_t data_size, const void *tag, size_t tag_size)

static SECURITY_READ_ONLY_LATE(struct crypto_functions) hosted_crypto = {
	.ccdigest_init_fn = ccdigest_init,
	.ccdigest_update_fn = ccdigest_update,
	.ccdigest_final_fn = ccdigest_final,
	.ccdigest_fn = ccdigest,
	.ccsha256_di = &ccsha256_ltc_di,
	.ccsha384_di = &ccsha384_ltc_di,
	.ccsha512_di = &ccsha512_ltc_di,

	.cchmac_init_fn = cchmac_init,
	.cchmac_update_fn = cchmac_update,
	.cchmac_final_fn = cchmac_final,
	.cchmac_fn = cchmac,

	.ccaes_cbc_encrypt = &dsx_aes_cbc_encrypt,
	.ccaes_cbc_decrypt = &dsx_aes_cbc_decrypt,
	.ccaes_gcm_encrypt = &dsx_aes_gcm_encrypt,
	.ccaes_gcm_decrypt = &dsx_aes_gcm_decrypt,
	.ccgcm_init_with_iv_fn = ccgcm_init_with_iv,
	.ccgcm_inc_iv_fn = ccgcm_inc_iv,

	.ccchacha20poly1305_fns = &chacha20poly1305,

	.ccdes_ecb_encrypt = &dsx_des_ecb_encrypt,
	.ccdes_ecb_decrypt = &dsx_des_ecb_decrypt,
	.cctdes_ecb_encrypt = &dsx_tdes_ecb_encrypt,
	.cctdes_ecb_decrypt = &dsx_tdes_ecb_decrypt,
	.ccdes_key_is_weak_fn = dsx_des_key_is_weak,

	.ccrng_fn = rng,

	.ccrsa_make_pub_fn = ccrsa_make_pub,
	.ccrsa_verify_pkcs1v15_fn = ccrsa_verify_pkcs1v15,

	.random_generate_fn = stream_generate,
	.random_uniform_fn = stream_uniform,
	.random_kmem_ctx_size_fn = stream_size,
	.random_kmem_init_fn = stream_init,

	.ccaes_ecb_encrypt = &missing_ccaes_ecb_encrypt,
	.ccaes_ecb_decrypt = &missing_ccaes_ecb_decrypt,
	.ccaes_ctr_crypt = &missing_ccaes_ctr_crypt,
	.ccdes_cbc_encrypt = &missing_ccdes_cbc_encrypt,
	.ccdes_cbc_decrypt = &missing_ccdes_cbc_decrypt,
	.cctdes_cbc_encrypt = &missing_cctdes_cbc_encrypt,
	.cctdes_cbc_decrypt = &missing_cctdes_cbc_decrypt,
	.ccaes_xts_encrypt = &missing_ccaes_xts_mode,
	.ccaes_xts_decrypt = &missing_ccaes_xts_mode,
	.ccdes_key_set_odd_parity_fn = missing_ccdes_key_set_odd_parity,
	.ccpad_cts3_encrypt_fn = missing_ccpad_cts3_encrypt,
	.ccpad_cts3_decrypt_fn = missing_ccpad_cts3_decrypt,
	.digest_ctx_size_fn = missing_digest_ctx_size,
	.digest_init_fn = missing_digest_init,
	.digest_update_fn = missing_digest_update,
	.digest_final_fn = missing_digest_final,
	.digest_fn = missing_digest,
	.hmac_ctx_size_fn = missing_hmac_ctx_size,
	.hmac_init_fn = missing_hmac_init,
	.hmac_update_fn = missing_hmac_update,
	.hmac_final_generate_fn = missing_hmac_final_generate,
	.hmac_final_verify_fn = missing_hmac_final_verify,
	.hmac_generate_fn = missing_hmac_generate,
	.hmac_verify_fn = missing_hmac_verify,
};

/* Before the kernel's map asks for random numbers through the table, later in the same phase. */
__startup_func
static void
hosted_crypto_register(void)
{
	hosted_crypto.ccmd5_di = ccmd5_di();
	hosted_crypto.ccsha1_di = ccsha1_di();
	if (register_crypto_functions(&hosted_crypto) != 0) {
		panic("dsx: the cryptographic functions were registered before");
	}
	register_and_init_prng(&hosted_prng, &hosted_prng_functions);
}
STARTUP(EARLY_BOOT, STARTUP_RANK_FIRST, hosted_crypto_register);
