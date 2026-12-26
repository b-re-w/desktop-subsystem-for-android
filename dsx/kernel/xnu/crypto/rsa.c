/* SPDX-License-Identifier: Apache-2.0 */
/* Signatures of RSA (PKCS#1 v1.5), by BearSSL. */
#include <bearssl_rsa.h>

#include <corecrypto/ccrsa.h>

#define MODULUS(key)    ((uint8_t *)((key) + 1))
#define EXPONENT(key)   (MODULUS(key) + (key)->words * 8)

int
ccrsa_make_pub(ccrsa_pub_ctx_t key, size_t exponent_size, const uint8_t *exponent,
    size_t modulus_size, const uint8_t *modulus)
{
	while (modulus_size != 0 && *modulus == 0) {
		modulus++;
		modulus_size--;
	}
	while (exponent_size != 0 && *exponent == 0) {
		exponent++;
		exponent_size--;
	}
	/* Both are odd, or it is no key. */
	if (modulus_size == 0 || modulus_size > key->words * 8 || modulus[modulus_size - 1] % 2 == 0 ||
	    exponent_size == 0 || exponent_size > key->words * 8 ||
	    exponent[exponent_size - 1] % 2 == 0) {
		key->modulus_size = 0;
		return -1;
	}
	memcpy(MODULUS(key), modulus, modulus_size);
	memcpy(EXPONENT(key), exponent, exponent_size);
	key->modulus_size = modulus_size;
	key->exponent_size = exponent_size;
	return 0;
}

int
ccrsa_verify_pkcs1v15(ccrsa_pub_ctx_t key, const uint8_t *oid, size_t digest_size,
    const uint8_t *digest, size_t signature_size, const uint8_t *signature, bool *valid)
{
	br_rsa_public_key public_key = {
		.n = MODULUS(key),
		.nlen = key->modulus_size,
		.e = EXPONENT(key),
		.elen = key->exponent_size,
	};
	uint8_t signed_digest[64];

	*valid = false;
	/* The library takes the name without its tag, and makes a header of up to 43 bytes of it. */
	if (key->modulus_size == 0 || digest_size == 0 || digest_size > sizeof(signed_digest) ||
	    oid[0] != 0x06 || oid[1] > 32) {
		return -1;
	}
	*valid = br_rsa_i62_pkcs1_vrfy(signature, signature_size, oid + 1, digest_size, &public_key,
	    signed_digest) == 1 && cc_cmp_safe(digest_size, signed_digest, digest) == 0;
	return 0;
}
