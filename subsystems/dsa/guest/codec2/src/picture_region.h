// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The memory a connection maps with the host for decoded pictures.
//
// The host's decoder writes each picture into a slot of the pictures' part of the connection's
// memory (shared_frames.h), and the stream carries only the slot's number and where it is
// (VideoFrame.slot). The HAL reads each picture from there into the app's buffer (a single copy:
// the app's buffers come from its surface, which allocates them, so a slot cannot be handed to the
// app as its buffer), and gives the slot back.
//
// The part starts with a header the HAL writes: the eight bytes "DSAVPIC1", then an id and the
// part's length, each eight bytes little endian. The HAL names the id when it opens the decoder;
// the host sends that stream's pictures in slots only when it finds the id there, so both are
// known to see the same memory.

#pragma once

#include <cstddef>
#include <cstdint>

namespace dsa::codec2 {

// The id in the header at `base`, or 0 when the `size` bytes there hold no header, or one
// that says the region is longer than they are.
uint64_t pictureRegionId(const uint8_t* base, size_t size);

// Writes the header of the `size` bytes of pictures at `base`, which the HAL made for one
// connection, with the id `id`.
void writePictureRegionHeader(uint8_t* base, size_t size, uint64_t id);

// The `length` bytes `offset` bytes into the `size` bytes at `base`, or nullptr when they do
// not lie wholly inside them, or inside the header.
const uint8_t* pictureRegionSlice(const uint8_t* base, size_t size, uint64_t offset, size_t length);

}  // namespace dsa::codec2
