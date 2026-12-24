// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Android's properties for the tests on the build machine: none is set.

#pragma once

#define PROP_VALUE_MAX 92

inline int __system_property_get(const char*, char* value) {
    value[0] = '\0';
    return 0;
}
