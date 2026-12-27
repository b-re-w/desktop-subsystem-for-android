// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Logging for the radio HAL, under the tag dsa-radio. A number, a text, or what names the SIM, its
// user or the modem is never written.

#pragma once

#include <android/log.h>

#ifndef LOG_TAG
#define LOG_TAG "dsa-radio"
#endif

#define RADIO_LOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)
#define RADIO_LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
