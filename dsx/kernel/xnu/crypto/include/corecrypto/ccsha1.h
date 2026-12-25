/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCSHA1_H_
#define _CORECRYPTO_CCSHA1_H_

#include <corecrypto/ccdigest.h>

#define CCSHA1_OUTPUT_SIZE      20
#define CCSHA1_STATE_SIZE       20
#define CCSHA1_BLOCK_SIZE       64

#if defined(__cplusplus)
extern "C" {
#endif

const struct ccdigest_info *ccsha1_di(void);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCSHA1_H_ */
