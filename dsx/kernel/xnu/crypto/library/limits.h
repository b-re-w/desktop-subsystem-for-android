/* SPDX-License-Identifier: Apache-2.0 */
/* BearSSL asks for these to know how wide a number is. */
#ifndef _DSX_CRYPTO_LIMITS_H_
#define _DSX_CRYPTO_LIMITS_H_

#define CHAR_BIT        8
#define INT_MAX         __INT_MAX__
#define UINT_MAX        (__INT_MAX__ * 2U + 1U)
#define LONG_MAX        __LONG_MAX__
#define ULONG_MAX       (__LONG_MAX__ * 2UL + 1UL)

#endif /* _DSX_CRYPTO_LIMITS_H_ */
