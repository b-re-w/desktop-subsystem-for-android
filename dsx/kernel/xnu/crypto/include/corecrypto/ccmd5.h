/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCMD5_H_
#define _CORECRYPTO_CCMD5_H_

#include <corecrypto/ccdigest.h>

#define CCMD5_OUTPUT_SIZE       16
#define CCMD5_STATE_SIZE        16
#define CCMD5_BLOCK_SIZE        64

#if defined(__cplusplus)
extern "C" {
#endif

const struct ccdigest_info *ccmd5_di(void);

#if defined(__cplusplus)
}
#endif

#endif /* _CORECRYPTO_CCMD5_H_ */
