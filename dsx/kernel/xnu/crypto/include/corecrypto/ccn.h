/* SPDX-License-Identifier: Apache-2.0 */
#ifndef _CORECRYPTO_CCN_H_
#define _CORECRYPTO_CCN_H_

#include <corecrypto/cc.h>

/* Sizes in words of 64 bits: of so many bits, and of so many bytes. */
#define ccn_nof(bits)           (((bits) + 63) / 64)
#define ccn_sizeof(bits)        (ccn_nof(bits) * 8)
#define ccn_sizeof_size(size)   ((((size) + 7) / 8) * 8)

#endif /* _CORECRYPTO_CCN_H_ */
