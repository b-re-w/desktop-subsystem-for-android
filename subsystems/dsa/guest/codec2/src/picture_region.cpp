// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "picture_region.h"

#include <cstring>

namespace dsa::codec2 {

namespace {

// The header's size, and where the slots may start: the header has the first 64 KiB.
constexpr size_t kHeaderBytes = 24;
constexpr uint64_t kSlotsStart = 64 * 1024;

uint64_t littleEndian64(const uint8_t* bytes) {
    uint64_t value = 0;
    for (int i = 7; i >= 0; --i) {
        value = (value << 8) | bytes[i];
    }
    return value;
}

}  // namespace

uint64_t pictureRegionId(const uint8_t* base, size_t size) {
    if (base == nullptr || size < kHeaderBytes || std::memcmp(base, "DSAVPIC1", 8) != 0) {
        return 0;
    }
    const uint64_t length = littleEndian64(base + 16);
    if (length > size) {
        return 0;
    }
    return littleEndian64(base + 8);
}

void writePictureRegionHeader(uint8_t* base, size_t size, uint64_t id) {
    if (base == nullptr || size < kHeaderBytes) {
        return;
    }
    std::memcpy(base, "DSAVPIC1", 8);
    for (int i = 0; i < 8; ++i) {
        base[8 + i] = static_cast<uint8_t>(id >> (8 * i));
        base[16 + i] = static_cast<uint8_t>(uint64_t{size} >> (8 * i));
    }
}

const uint8_t* pictureRegionSlice(const uint8_t* base, size_t size, uint64_t offset, size_t length) {
    if (base == nullptr || length == 0 || offset < kSlotsStart || offset > size || length > size - offset) {
        return nullptr;
    }
    return base + offset;
}

}  // namespace dsa::codec2
