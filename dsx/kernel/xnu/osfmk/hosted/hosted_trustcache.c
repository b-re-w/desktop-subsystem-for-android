/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Which entitlement a process needs to load a trust cache of each type. Apple keeps this table in
 * a library it does not publish (libTrustCache), and nothing here can check a trust cache yet. So
 * every type names an entitlement that nothing can have, and every request is refused with the
 * kernel's own "unsatisfied entitlement".
 */
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <TrustCache/API.h>

#define REFUSED { .entitlementValue = "dsx: no trust cache can be loaded" }
#define FOUR_REFUSED REFUSED, REFUSED, REFUSED, REFUSED

const TCTypeConfig_t TCTypeConfig[kTCTypeTotal] = {
	FOUR_REFUSED, FOUR_REFUSED, FOUR_REFUSED, FOUR_REFUSED, FOUR_REFUSED, FOUR_REFUSED,
};
_Static_assert(kTCTypeTotal == 24, "a type without an entry would need no entitlement");
