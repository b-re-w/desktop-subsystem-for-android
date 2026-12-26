// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "renderer_watch.h"

#include <fcntl.h>

#include <cstdint>

namespace dsa::hwc {

std::optional<RendererWatch> RendererWatch::open(const char* const* paths, size_t count) {
    std::vector<UniqueFd> devices;
    for (size_t i = 0; i < count; i++) {
        int fd;
        do {
            fd = ::open(paths[i], O_RDWR | O_CLOEXEC);
        } while (fd < 0 && errno == EINTR);
        if (fd < 0) {
            return std::nullopt;
        }
        devices.emplace_back(fd);
    }
    return RendererWatch(std::move(devices));
}

RendererWatch::Said RendererWatch::wait(int asked, bool forReady) const {
    std::vector<pollfd> waits;
    for (const UniqueFd& device : mDevices) {
        // A hang-up is told whether it is asked for or not.
        waits.push_back(pollfd{device.get(), static_cast<short>(forReady ? POLLIN : 0), 0});
    }
    waits.push_back(pollfd{asked, POLLIN, 0});
    size_t there = 0;
    while (!forReady || there < mDevices.size()) {
        if (poll(waits.data(), waits.size(), -1) < 0) {
            if (errno == EINTR) {
                continue;
            }
            return Said::kFailed;
        }
        for (size_t i = 0; i < mDevices.size(); i++) {
            if (waits[i].revents & (POLLHUP | POLLERR | POLLNVAL)) {
                return Said::kGone;
            }
            if (waits[i].revents & POLLIN) {
                // There: the rest are waited for.
                waits[i].fd = -1;
                there++;
            }
        }
        if (waits.back().revents != 0) {
            if ((waits.back().revents & POLLIN) == 0) {
                return Said::kFailed;
            }
            forgetAsked(asked);
            return Said::kAsked;
        }
    }
    return Said::kReady;
}

void askWatch(int asked) {
    const uint64_t one = 1;
    while (write(asked, &one, sizeof(one)) < 0 && errno == EINTR) {
    }
}

void forgetAsked(int asked) {
    uint64_t count;
    while (read(asked, &count, sizeof(count)) < 0 && errno == EINTR) {
    }
}

}  // namespace dsa::hwc
