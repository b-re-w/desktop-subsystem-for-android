// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Reaches the host renderer again after its connection broke, and asks for a frame once it
// has. A try that fails waits for the host's word that it listens on a device port again: the
// window manager says so each time it starts listening for the guest's graphics, so a window
// manager that started again is reached at once, and nothing is tried on a timer meanwhile.
// It also asks for a frame at a time the composer names.

#pragma once

#include <condition_variable>
#include <cstdint>
#include <functional>
#include <mutex>
#include <thread>

#include "port_news.h"

namespace dsa::hwc {

class Reconnector {
   public:
    // `connect` tries once to reach the host renderer and takes the connection: true when it
    // did. `refresh` asks SurfaceFlinger for a frame. `missed` is told of the first failed try
    // after each break. All are called on the reconnector's own thread.
    Reconnector(std::function<bool()> connect, std::function<void()> refresh,
                std::function<void()> missed, device_ports::PortNews& news);
    ~Reconnector();

    Reconnector(const Reconnector&) = delete;
    Reconnector& operator=(const Reconnector&) = delete;

    // The connection broke, or is not there yet.
    void lost();

    // Asks for a frame at `steadyMs` (milliseconds of the steady clock), in place of the time
    // asked for before.
    void refreshAt(int64_t steadyMs);

   private:
    void run();
    bool stopping();

    std::function<bool()> mConnect;
    std::function<void()> mRefresh;
    std::function<void()> mMissed;
    device_ports::PortNews& mNews;

    std::mutex mLock;
    std::condition_variable mWake;
    bool mStopping = false;
    // Starts true: the first connection is made here too.
    bool mLost = true;
    // Steady clock milliseconds; 0 for none.
    int64_t mRefreshAtMs = 0;
    // Last, so it starts once everything it uses is there.
    std::thread mThread;
};

}  // namespace dsa::hwc
