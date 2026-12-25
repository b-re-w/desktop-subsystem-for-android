// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Frames in memory the HAL maps with the host, instead of in the connection's stream.
//
// Where the guest's kernel is a program of the host and the host's device runs in the kernel's
// own process, the socket a device gives can be mapped once: the pages are the kernel's, and the
// host sees the same ones. A large frame (sound, a packet, a picture) is then written there once
// and only its place goes on the stream: its length with kInMemory set, then its position, eight
// bytes, little endian. A small frame, or one that finds no room, goes on the stream as it is,
// so the stream keeps the frames' order. A program of the host that runs elsewhere has no such
// memory, and every frame goes on the stream.
//
// The HAL writes the header before it names a frame there (eight-byte numbers, little endian):
//   0  "DSXFRAME"
//   8, 16   where the frames the HAL sends are, and how many bytes they have
//   24, 32  where the frames the host sends are, and how many bytes they have
//   40  how far the host has taken the HAL's frames, which only the host writes
//   48  how far the HAL has taken the host's frames, which only the HAL writes
//   56  where the device's own part begins (a video's pictures), or 0 for none
// Each side's frames go round in their part. A frame's position counts the bytes from the first
// frame on, also those skipped, and it lies whole at the position modulo the part's length.
// dsx_transport::shared on the host is the other half, and its tests are this layout's.

#pragma once

#include <sys/mman.h>
#include <unistd.h>

#include <atomic>
#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <vector>

namespace dsa::device_ports {

constexpr uint32_t kInMemory = 1u << 31;
// The bytes a frame in the memory takes on the stream.
constexpr size_t kMarkLength = 12;
// Shorter frames cost less on the stream than their mark does.
constexpr size_t kLargeFrame = 1024;
// What the kernel shares memory in, and where a device's own part begins.
constexpr size_t kSharedPiece = 64 * 1024;

class SharedFrames {
   public:
    SharedFrames() = default;
    SharedFrames(const SharedFrames&) = delete;
    SharedFrames& operator=(const SharedFrames&) = delete;
    ~SharedFrames() { unmap(); }

    // Maps the memory of the connection `fd`: `sent` bytes for the HAL's frames, `received` for
    // the host's, and `own` for the device, which begins at a whole kSharedPiece. False, with
    // errno, where the connection has no such memory (a host program elsewhere);
    // every frame then goes on the stream.
    bool map(int fd, size_t sent, size_t received, size_t own = 0) {
        unmap();
        const size_t rings = kHeader + sent + received;
        const size_t ownAt = own == 0 ? 0 : roundUp(rings, kSharedPiece);
        const size_t length = roundUp(own == 0 ? rings : ownAt + own, kSharedPiece);
        void* at = mmap(nullptr, length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (at == MAP_FAILED) {
            return false;
        }
        mBase = static_cast<uint8_t*>(at);
        mLength = length;
        mSentAt = kHeader;
        mSentLength = sent;
        mReceivedAt = kHeader + sent;
        mReceivedLength = received;
        mOwnAt = ownAt;
        mNext = 0;
        store(8, mSentAt);
        store(16, mSentLength);
        store(24, mReceivedAt);
        store(32, mReceivedLength);
        store(40, 0);
        store(48, 0);
        store(56, mOwnAt);
        // The magic last: the host reads nothing of a header without it.
        std::atomic_thread_fence(std::memory_order_release);
        std::memcpy(mBase, "DSXFRAME", 8);
        return true;
    }

    void unmap() {
        if (mBase != nullptr) {
            munmap(mBase, mLength);
        }
        mBase = nullptr;
        mLength = 0;
    }

    bool mapped() const { return mBase != nullptr; }

    // The device's own part, or null when there is none.
    uint8_t* own() const { return mBase != nullptr && mOwnAt != 0 ? mBase + mOwnAt : nullptr; }
    size_t ownLength() const { return mOwnAt == 0 ? 0 : mLength - mOwnAt; }

    // Writes the frame of `size` bytes that `write` puts at the place it is given, and fills
    // `mark` with what goes on the stream in its place. False when it goes on the stream itself:
    // it is small, or there is no room for it now. A sender never waits for room.
    template <typename Write>
    bool put(size_t size, Write&& write, uint8_t (&mark)[kMarkLength]) {
        const uint64_t ring = mSentLength;
        if (mBase == nullptr || size < kLargeFrame || size > ring || size > kMostFrame) {
            return false;
        }
        const uint64_t taken = load(40);
        if (taken > mNext) {
            // The host says it took what was never sent: nothing it says can be trusted.
            return false;
        }
        uint64_t at = mNext;
        if (at % ring + size > ring) {
            at += ring - at % ring;
        }
        if (at + size - taken > ring) {
            return false;
        }
        write(mBase + mSentAt + at % ring);
        mNext = at + size;
        const uint32_t word = static_cast<uint32_t>(size) | kInMemory;
        for (int i = 0; i < 4; ++i) mark[i] = static_cast<uint8_t>(word >> (8 * i));
        for (int i = 0; i < 8; ++i) mark[4 + i] = static_cast<uint8_t>(at >> (8 * i));
        return true;
    }

    // Puts the `size` bytes at `bytes` as above.
    bool put(const uint8_t* bytes, size_t size, uint8_t (&mark)[kMarkLength]) {
        return put(size, [&](uint8_t* to) { std::memcpy(to, bytes, size); }, mark);
    }

    // Where the host's frame of `size` bytes at position `at` is, or null when that is no place
    // in the memory a frame can be. The caller reads it, then says so with taken().
    const uint8_t* find(size_t size, uint64_t at) const {
        const uint64_t ring = mReceivedLength;
        if (mBase == nullptr || size == 0 || size > ring || size > kMostFrame) {
            return nullptr;
        }
        const uint64_t offset = at % ring;
        if (offset + size > ring) {
            return nullptr;
        }
        return mBase + mReceivedAt + offset;
    }

    // The host's frames are taken up to the end of the one at `at` of `size` bytes: it may
    // write that memory again.
    void taken(size_t size, uint64_t at) { store(48, at + size); }

    // Reads the next frame of the stream with `readAll` (to, size: false when the stream
    // failed or ended) and hands its bytes to `use` (bytes, size) where they lie: a frame in
    // the memory is read there, not copied out, and the host may write there again only once
    // `use` returns; a frame on the stream is read into `scratch`. False when the stream ended,
    // a frame was longer than `most` or its place was none in the memory.
    template <typename ReadAll, typename Use>
    bool read(ReadAll&& readAll, size_t most, std::vector<uint8_t>& scratch, Use&& use) {
        uint8_t header[4];
        if (!readAll(header, sizeof(header))) return false;
        size_t size = 0;
        if (!inMemory(header, &size)) {
            if (size > most) return false;
            scratch.resize(size);
            if (size != 0 && !readAll(scratch.data(), size)) return false;
            use(static_cast<const uint8_t*>(scratch.data()), size);
            return true;
        }
        uint8_t place[kMarkLength - 4];
        if (!readAll(place, sizeof(place))) return false;
        const uint64_t at = position(place);
        const uint8_t* bytes = find(size, at);
        if (bytes == nullptr) return false;
        use(bytes, size);
        taken(size, at);
        return true;
    }

    // Whether the first four bytes of a frame on the stream say it is in the memory, and how
    // long it is.
    static bool inMemory(const uint8_t* word, size_t* size) {
        const uint32_t value = static_cast<uint32_t>(word[0]) |
                               (static_cast<uint32_t>(word[1]) << 8) |
                               (static_cast<uint32_t>(word[2]) << 16) |
                               (static_cast<uint32_t>(word[3]) << 24);
        *size = value & ~kInMemory;
        return (value & kInMemory) != 0;
    }

    // The position in the eight bytes after a mark's length.
    static uint64_t position(const uint8_t* bytes) {
        uint64_t at = 0;
        for (int i = 0; i < 8; ++i) at |= static_cast<uint64_t>(bytes[i]) << (8 * i);
        return at;
    }

   private:
    static constexpr size_t kHeader = 64;
    // As the host's transport, the longest frame.
    static constexpr size_t kMostFrame = 16 * 1024 * 1024;

    static size_t roundUp(size_t value, size_t unit) { return (value + unit - 1) / unit * unit; }

    std::atomic<uint64_t>* word(size_t at) const {
        return reinterpret_cast<std::atomic<uint64_t>*>(mBase + at);
    }
    void store(size_t at, uint64_t value) { word(at)->store(value, std::memory_order_release); }
    uint64_t load(size_t at) const { return word(at)->load(std::memory_order_acquire); }

    uint8_t* mBase = nullptr;
    size_t mLength = 0;
    size_t mSentAt = 0;
    size_t mSentLength = 0;
    size_t mReceivedAt = 0;
    size_t mReceivedLength = 0;
    size_t mOwnAt = 0;
    uint64_t mNext = 0;
};

}  // namespace dsa::device_ports
