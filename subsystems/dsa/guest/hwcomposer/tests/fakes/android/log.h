// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Android's log for the tests on the build machine: nothing is written.

#pragma once

enum { ANDROID_LOG_DEBUG = 3, ANDROID_LOG_INFO, ANDROID_LOG_WARN, ANDROID_LOG_ERROR };

inline int __android_log_print(int, const char*, const char*, ...) { return 0; }
