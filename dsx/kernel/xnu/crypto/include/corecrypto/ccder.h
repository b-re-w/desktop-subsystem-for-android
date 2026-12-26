/* SPDX-License-Identifier: Apache-2.0 */
/* Two types that a header of code signing names. Nothing here reads DER. */
#ifndef _CORECRYPTO_CCDER_H_
#define _CORECRYPTO_CCDER_H_

#include <corecrypto/cc.h>

typedef unsigned long ccder_tag;

typedef struct {
	const uint8_t *der;
	const uint8_t *der_end;
} ccder_read_blob;

#endif /* _CORECRYPTO_CCDER_H_ */
