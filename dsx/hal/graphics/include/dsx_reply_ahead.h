// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Taking a waiting reply of the host renderer in one call of the kernel.
//
// The guest's Vulkan encoder reads a reply field by field, a handle and then a result, and
// each field was a recv of its own, although the renderer sends the whole reply at once. In
// the new structure a call of the kernel is a trip to another process of the host, so the
// second field cost as much as the first.
//
// A read now offers the kernel two places: the caller's buffer, and behind it a small one that
// belongs to the stream. What the caller asked for still goes straight to its own buffer, and
// what waits after it is kept for the next read. A read never waits for more than the caller
// asked for, and it copies nothing twice but the few bytes kept.
//
// Bytes kept are read before anything else, also after the renderer closed the connection, so
// they come in order and none is lost. A stream belongs to one thread at a time, as before.

#pragma once

#include <sys/socket.h>
#include <sys/types.h>
#include <sys/uio.h>

#include <cerrno>
#include <cstddef>
#include <cstring>

namespace dsx {

// The fields that follow a reply's first one: handles, results and counts of 4 or 8 bytes.
// More than this waiting costs one more call, as every field did before. It is part of the
// stream's object, so a stream takes this much memory more and no allocation.
inline constexpr size_t kReplyAheadBytes = 256;

class ReplyAhead {
public:
    // Reads all of `size` bytes from the socket `fd` into `buffer`. False once the connection
    // ended or failed before that many came; `closed` then says which, and errno the failure.
    bool readFully(int fd, void* buffer, size_t size, bool* closed = nullptr) {
        auto* cursor = static_cast<unsigned char*>(buffer);
        const size_t had = take(cursor, size);
        cursor += had;
        size -= had;
        while (size != 0) {
            const ssize_t received = receive(fd, cursor, size);
            if (received <= 0) {
                if (closed) *closed = received == 0;
                return false;
            }
            cursor += received;
            size -= static_cast<size_t>(received);
        }
        return true;
    }

    // Reads what is there, at most `size` bytes, waiting until at least one comes. Returns how
    // many came, 0 once the connection ended, or -1 with errno set.
    ssize_t readSome(int fd, void* buffer, size_t size) {
        const size_t had = take(static_cast<unsigned char*>(buffer), size);
        return had != 0 || size == 0 ? static_cast<ssize_t>(had) : receive(fd, buffer, size);
    }

    // How many bytes are kept for the next read.
    size_t waiting() const { return end_ - start_; }

private:
    // Moves what is kept to the caller, at most `size` bytes.
    size_t take(unsigned char* buffer, size_t size) {
        const size_t count = size < waiting() ? size : waiting();
        if (count != 0) {
            std::memcpy(buffer, kept_ + start_, count);
            start_ += count;
        }
        return count;
    }

    // One call of the kernel for `size` bytes, with nothing kept: returns how many of them
    // came. Bytes come to be kept only once all of `size` are there.
    ssize_t receive(int fd, void* buffer, size_t size) {
        iovec places[2] = {{buffer, size}, {kept_, sizeof(kept_)}};
        msghdr message = {};
        message.msg_iov = places;
        message.msg_iovlen = 2;
        ssize_t received;
        do {
            received = recvmsg(fd, &message, 0);
        } while (received < 0 && errno == EINTR);
        start_ = 0;
        end_ = 0;
        if (received > 0 && static_cast<size_t>(received) > size) {
            end_ = static_cast<size_t>(received) - size;
            received = static_cast<ssize_t>(size);
        }
        return received;
    }

    size_t start_ = 0;
    size_t end_ = 0;
    unsigned char kept_[kReplyAheadBytes];
};

}  // namespace dsx
