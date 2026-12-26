/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCRSA_H_
#define _CORECRYPTO_CCRSA_H_

#include <corecrypto/ccn.h>

#if defined(__cplusplus)
extern "C" {
#endif

/* A public key: this, then room for the modulus, then as much for the exponent. */
struct ccrsa_pub_ctx {
	size_t words;                   /* how many words of 64 bits each of the two has */
	size_t modulus_size;            /* how many bytes of them are used */
	size_t exponent_size;
};
typedef struct ccrsa_pub_ctx *ccrsa_pub_ctx_t;

#define ccrsa_pub_ctx_decl(size, name) \
	struct ccrsa_pub_ctx name[1 + cc_ctx_n(struct ccrsa_pub_ctx, 2 * (size))]
#define ccrsa_ctx_n(key)        ((key)->words)

/* Zero when the key can be used. The numbers have their highest byte first. */
int ccrsa_make_pub(ccrsa_pub_ctx_t key, size_t exponent_size, const uint8_t *exponent,
    size_t modulus_size, const uint8_t *modulus);

/* Zero when the question could be asked, and then `valid` is the answer. */
int ccrsa_verify_pkcs1v15(ccrsa_pub_ctx_t key, const uint8_t *oid, size_t digest_size,
    const uint8_t *digest, size_t signature_size, const uint8_t *signature, bool *valid);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCRSA_H_ */
