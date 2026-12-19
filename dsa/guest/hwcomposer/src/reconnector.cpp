// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "reconnector.h"

#include <chrono>
#include <optional>
#include <utility>

#include "ask_until_answered.h"

namespace dsa::hwc {

Reconnector::Reconnector(std::function<bool()> connect, std::function<void()> refresh,
                         std::function<void()> missed, device_ports::PortNews& news)
    : mConnect(std::move(connect)),
      mRefresh(std::move(refresh)),
      mMissed(std::move(missed)),
      mNews(news),
      mThread([this] { run(); }) {}

Reconnector::~Reconnector() {
    {
        std::lock_guard<std::mutex> lock(mLock);
        mStopping = true;
    }
    mWake.notify_all();
    // A try that waits for the host's word looks at `stopping` again.
    mNews.wake();
    mThread.join();
}

void Reconnector::lost() {
    std::lock_guard<std::mutex> lock(mLock);
    if (!mLost) {
        mLost = true;
        mWake.notify_all();
    }
}

void Reconnector::refreshAt(int64_t steadyMs) {
    const int64_t at = steadyMs > 0 ? steadyMs : 1;
    std::lock_guard<std::mutex> lock(mLock);
    mRefreshAtMs = at;
    mWake.notify_all();
}

bool Reconnector::stopping() {
    std::lock_guard<std::mutex> lock(mLock);
    return mStopping;
}

void Reconnector::run() {
    using Clock = std::chrono::steady_clock;
    std::unique_lock<std::mutex> lock(mLock);
    while (!mStopping) {
        if (mLost) {
            lock.unlock();
            const std::optional<bool> reached = device_ports::askUntilAnswered<bool>(
                mNews, [this] { return stopping(); },
                [this]() -> std::optional<bool> {
                    return mConnect() ? std::optional<bool>(true) : std::nullopt;
                },
                mMissed);
            if (reached) {
                {
                    std::lock_guard<std::mutex> reset(mLock);
                    mLost = false;
                }
                mRefresh();
            }
            lock.lock();
            continue;
        }
        if (mRefreshAtMs != 0) {
            const Clock::time_point due{std::chrono::milliseconds(mRefreshAtMs)};
            if (Clock::now() >= due) {
                mRefreshAtMs = 0;
                lock.unlock();
                mRefresh();
                lock.lock();
                continue;
            }
            mWake.wait_until(lock, due);
            continue;
        }
        mWake.wait(lock, [this] { return mStopping || mLost || mRefreshAtMs != 0; });
    }
}

}  // namespace dsa::hwc
