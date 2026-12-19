// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "host_stream.h"

#include <sys/socket.h>
#include <unistd.h>

#include <cerrno>
#include <cstdlib>
#include <cstring>

#include "dsx_spare_pages.h"
#include "host_socket.h"
#include "log.h"

// The shared core's graphics headers declare their names in dsx; DSA's code finds them as
// its own.
namespace dsa {
using namespace dsx;
}  // namespace dsa

namespace dsa::hwc {

HostStream::HostStream(size_t bufferSize, const char* name, uint32_t port)
    : IOStream(bufferSize), mName(name), mPort(port), mBufferSize(bufferSize) {}

HostStream::~HostStream() {
    if (mFd >= 0) {
        close(mFd);
    }
    free(mBuffer);
}

bool HostStream::open() {
    const int fd = device_ports::connectToHost(mName, mPort);
    if (fd < 0) {
        HWC_LOGW("cannot reach the host renderer (%s, port %u): %s", mName, mPort,
                 strerror(errno));
        return false;
    }
    mFd = fd;
    mFailed = false;
    return true;
}

void* HostStream::allocBuffer(size_t minSize) {
    const size_t size = minSize > mBufferSize ? minSize : mBufferSize;
    auto* grown = static_cast<unsigned char*>(realloc(mBuffer, size));
    if (!grown) {
        HWC_LOGE("cannot allocate %zu bytes for the host renderer stream", size);
        mFailed = true;
        return nullptr;
    }
    mBuffer = grown;
    mBufferSize = size;
    return mBuffer;
}

int HostStream::commitBuffer(size_t size) {
    if (size == 0) {
        return 0;
    }
    const int result = writeFully(mBuffer, size);
    // What was sent is dead: the next command writes the buffer again before anything reads
    // it. The buffer grows to the largest command the hwcomposer ever sent (a picture a CPU
    // wrote goes up through it), so the pages past its first part go back when the guest
    // reclaims page cache, as the apps' streams do, and steady frames reuse them in place.
    dsx::releaseSparePages(mBuffer, size);
    return result;
}

int HostStream::writeFully(const void* buf, size_t len) {
    if (mFd < 0 || mFailed || (!buf && len != 0)) {
        mFailed = true;
        return -1;
    }
    const auto* cursor = static_cast<const unsigned char*>(buf);
    while (len != 0) {
        const ssize_t written = send(mFd, cursor, len, MSG_NOSIGNAL);
        if (written > 0) {
            cursor += written;
            len -= static_cast<size_t>(written);
        } else if (written < 0 && errno == EINTR) {
            continue;
        } else {
            HWC_LOGE("the host renderer connection broke while writing: %s", strerror(errno));
            mFailed = true;
            return -1;
        }
    }
    return 0;
}

const unsigned char* HostStream::readFully(void* buf, size_t len) {
    if (mFd < 0 || mFailed || (!buf && len != 0)) {
        mFailed = true;
        if (buf && len) {
            memset(buf, 0, len);
        }
        return nullptr;
    }
    auto* cursor = static_cast<unsigned char*>(buf);
    size_t left = len;
    while (left != 0) {
        const ssize_t received = recv(mFd, cursor, left, 0);
        if (received > 0) {
            cursor += received;
            left -= static_cast<size_t>(received);
        } else if (received < 0 && errno == EINTR) {
            continue;
        } else {
            HWC_LOGE("the host renderer connection broke while reading: %s",
                     received == 0 ? "closed by the host" : strerror(errno));
            mFailed = true;
            // The encoder returns whatever is in the buffer; make it a defined value.
            memset(buf, 0, len);
            return nullptr;
        }
    }
    return static_cast<const unsigned char*>(buf);
}

const unsigned char* HostStream::commitBufferAndReadFully(size_t size, void* buf, size_t len) {
    if (commitBuffer(size) != 0) {
        if (buf && len) {
            memset(buf, 0, len);
        }
        return nullptr;
    }
    return readFully(buf, len);
}

const unsigned char* HostStream::read(void* buf, size_t* inoutLen) {
    if (mFd < 0 || mFailed || !buf || !inoutLen) {
        return nullptr;
    }
    for (;;) {
        const ssize_t received = recv(mFd, buf, *inoutLen, 0);
        if (received > 0) {
            *inoutLen = static_cast<size_t>(received);
            return static_cast<const unsigned char*>(buf);
        }
        if (received < 0 && errno == EINTR) {
            continue;
        }
        mFailed = true;
        return nullptr;
    }
}

}  // namespace dsa::hwc
