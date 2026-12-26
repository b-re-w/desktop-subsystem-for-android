/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What the kernel asks two of Apple's extensions, AppleMobileFileIntegrity and AppleImage4: which
 * entitlements a process has, and which programs and images Apple signed for. Neither is published,
 * and the kernel does not start without them.
 *
 * Nothing here checks a signature, so nothing is said to have one: no process has an entitlement,
 * no program is in a trust cache, and none can be loaded. Each answer is one the kernel already
 * knows what to do with, and each of them refuses.
 */
#include <mach/kern_return.h>
#include <libkern/libkern.h>
#include <libkern/img4/interface.h>
#include <libkern/amfi/amfi.h>
#include <TrustCache/API.h>

extern void hosted_signatures_register(void);

static kern_return_t
no_boolean(__unused const proc_t proc, __unused const char *name)
{
	return KERN_DENIED;
}

static kern_return_t
no_string(__unused const proc_t proc, __unused const char *name, __unused const char *value)
{
	return KERN_DENIED;
}

static kern_return_t
no_object(__unused const proc_t proc, __unused const char *name, __unused void **object)
{
	return KERN_DENIED;
}

/* The kernel offers this to make the questions quicker to answer. They are quick as they are. */
static kern_return_t
nothing_to_speed_up(__unused void *entitlements, __unused struct cs_blob *blob,
    __unused const CEContext_t *context)
{
	return KERN_SUCCESS;
}

static TCReturn_t
not_loaded(void)
{
	return (TCReturn_t){ .error = kTCReturnNotPermitted };
}

static TCReturn_t
not_found(void)
{
	return (TCReturn_t){ .error = kTCReturnNotFound };
}

static TCReturn_t
load_module(__unused TrustCacheRuntime_t *runtime, __unused const TCType_t type,
    __unused TrustCache_t *cache, __unused const uintptr_t data, __unused const size_t size)
{
	return not_loaded();
}

static TCReturn_t
load(__unused TrustCacheRuntime_t *runtime, __unused TCType_t type, __unused TrustCache_t *cache,
    __unused const uintptr_t payload, __unused const size_t payload_size,
    __unused const uintptr_t manifest, __unused const size_t manifest_size)
{
	return not_loaded();
}

static TCReturn_t
query(__unused const TrustCacheRuntime_t *runtime, __unused TCQueryType_t type,
    __unused const uint8_t hash[kTCEntryHashSize], __unused TrustCacheQueryToken_t *token)
{
	return not_found();
}

static TCReturn_t
check_for_uuid(__unused const TrustCacheRuntime_t *runtime, __unused const uint8_t uuid[kUUIDSize],
    __unused const TrustCache_t **cache)
{
	return not_found();
}

/*
 * What is not here is asked only of an entitlements object or a trust cache that this gave out, and
 * it gives out neither.
 */
static const amfi_t entitlements = {
	.TrustCache = {
		.version = TRUST_CACHE_INTERFACE_VERSION,
		.loadModule = load_module,
		.load = load,
		.query = query,
		.checkRuntimeForUUID = check_for_uuid,
	},
	.OSEntitlements = {
		.version = OSENTITLEMENTS_INTERFACE_VERSION,
		.adjustContext = nothing_to_speed_up,
		.queryEntitlementBooleanWithProc = no_boolean,
		.queryEntitlementStringWithProc = no_string,
		.copyEntitlementAsOSObjectWithProc = no_object,
	},
};

/* The first version, which has no function to verify an image with. */
static const img4_interface_t images = {
	.i4if_version = 1,
};

void
hosted_signatures_register(void)
{
	img4_interface_register(&images);
	amfi_interface_register(&entitlements);
}
