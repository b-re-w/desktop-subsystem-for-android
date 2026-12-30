// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Where the time of the renderer's start goes, for one line of its log.
//
// The start is one thread's work, one step after the other: gfxstream's part makes a Vulkan
// instance, looks at the devices, makes its own, and what it composes windows with. Each step reads the
// clock once. After the start nothing is noted, so a device that is made again later costs nothing here.

#pragma once

#include <chrono>
#include <mutex>
#include <string>
#include <utility>

namespace dsx {

class StartSteps {
   public:
    using Clock = std::chrono::steady_clock;

    void begin(Clock::time_point now = Clock::now()) {
        std::lock_guard<std::mutex> lock(mMutex);
        mSaid.clear();
        mLast = now;
        mGoes = true;
    }

    // What was done since the step before took until now.
    void done(const char* what, Clock::time_point now = Clock::now()) {
        std::lock_guard<std::mutex> lock(mMutex);
        if (!mGoes) {
            return;
        }
        if (!mSaid.empty()) {
            mSaid += ", ";
        }
        mSaid += what;
        mSaid += " " + milliseconds(now - mLast);
        mLast = now;
    }

    // The steps, and none is noted from here on.
    std::string end() {
        std::lock_guard<std::mutex> lock(mMutex);
        mGoes = false;
        return std::move(mSaid);
    }

    static std::string milliseconds(Clock::duration took) {
        return std::to_string(
                   std::chrono::duration_cast<std::chrono::milliseconds>(took).count()) +
               " ms";
    }

   private:
    std::mutex mMutex;
    std::string mSaid;
    Clock::time_point mLast;
    bool mGoes = false;
};

inline StartSteps& startSteps() {
    static StartSteps steps;
    return steps;
}

}  // namespace dsx
