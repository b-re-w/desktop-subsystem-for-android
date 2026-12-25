/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCSHA2_H_
#define _CORECRYPTO_CCSHA2_H_

#include <corecrypto/ccdigest.h>

#define CCSHA256_OUTPUT_SIZE    32
#define CCSHA256_STATE_SIZE     32
#define CCSHA256_BLOCK_SIZE     64

#define CCSHA384_OUTPUT_SIZE    48
#define CCSHA384_STATE_SIZE     64
#define CCSHA384_BLOCK_SIZE     128

#define CCSHA512_OUTPUT_SIZE    64
#define CCSHA512_STATE_SIZE     64
#define CCSHA512_BLOCK_SIZE     128

#if defined(__cplusplus)
extern "C" {
#endif

const struct ccdigest_info *ccsha256_di(void);
const struct ccdigest_info *ccsha384_di(void);
const struct ccdigest_info *ccsha512_di(void);

/* What the functions above give, for tables that are made before any code runs. */
extern const struct ccdigest_info ccsha256_ltc_di;
extern const struct ccdigest_info ccsha384_ltc_di;
extern const struct ccdigest_info ccsha512_ltc_di;

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCSHA2_H_ */
