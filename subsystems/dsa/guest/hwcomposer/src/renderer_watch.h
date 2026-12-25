// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#pragma once

#include <cstddef>
#include <optional>
#include <utility>
#include <vector>

#include "unique_fd.h"

namespace dsa::hwc {

// The guest kernel's devices for the host's renderer, from one opening on. Each says when its
// program is there to connect to, and hangs up for good once the program went away since the
// opening. So a watch opened before a connection is tried misses nothing that happens after.
class RendererWatch {
   public:
    enum class Said {
        // Every device's program is there.
        kReady,
        // One went away: a new watch is needed.
        kGone,
        // The caller's eventfd was written. It is read, so it says so once.
        kAsked,
        // The devices cannot be waited for.
        kFailed,
    };

    // None where one of the devices is missing.
    static std::optional<RendererWatch> open(const char* const* paths, size_t count);
    explicit RendererWatch(std::vector<UniqueFd> devices) : mDevices(std::move(devices)) {}

    Said untilReady(int asked) const { return wait(asked, true); }
    Said untilGone(int asked) const { return wait(asked, false); }

   private:
    Said wait(int asked, bool forReady) const;

    std::vector<UniqueFd> mDevices;
};

// Writes and reads an eventfd that wakes a watch.
void askWatch(int asked);
void forgetAsked(int asked);

}  // namespace dsa::hwc
