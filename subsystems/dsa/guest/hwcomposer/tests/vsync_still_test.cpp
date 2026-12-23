// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The display's ticks stop while nothing is drawn, and a frame that comes after that is neither
// late nor shown twice. SurfaceFlinger decides both (its patch "stop the display's ticks while
// nothing is drawn"), and the composer keeps the ticks' grid meanwhile. SurfaceFlinger cannot be
// built here, so its rules are written out below, on a clock of the test's own; the composer's
// side is the real code. framework/test_still_vsync_patches.py checks that the patch has the same
// numbers.

#include <cstdint>
#include <initializer_list>

#include "test_main.h"
#include "vsync_thread.h"

using namespace dsa::hwc;

namespace {

constexpr int64_t kMs = 1'000'000;
constexpr int64_t kSecond = 1000 * kMs;
constexpr int64_t kHour = 3600 * kSecond;
// VSyncReactor::kHwVsyncAfterUse and Scheduler::resync's kIgnoreDelay.
constexpr int64_t kStillAfter = 750 * kMs;
constexpr int kSamplesNeeded = 6;

struct Rate {
    int32_t mode;    // the period of the display's mode, which SurfaceFlinger calls ideal
    int32_t screen;  // the period of the host's screen, at which the composer ticks
};
// 60 Hz, a 59.94 Hz screen shown as 60 Hz, 75, 120, 144 (143.98), 165 and 240 Hz.
constexpr Rate kRates[] = {{16666666, 16666666}, {16666666, 16683350}, {13333333, 13333333},
                           {8333333, 8333333},   {6944444, 6945409},   {6060606, 6060606},
                           {4166666, 4166666}};

// SurfaceFlinger's side, and the composer's ticks as time goes on.
class Screen {
   public:
    // `keepsGrid`: SurfaceFlinger goes on from the last tick its samples predict as the ticks
    // come back, and not from the last one it heard.
    Screen(Rate rate, bool keepsGrid) : mRate(rate), mKeepsGrid(keepsGrid) {}

    // The ticks that come until `now`.
    void until(int64_t now) {
        while (mOn) {
            const int64_t tick = nextVsyncAfter(mLastTick, mClock, mRate.screen);
            if (tick > now) {
                break;
            }
            mClock = mLastTick = tick;
            ++ticks;
            ++mSamples;
            mModel = tick;
            // The slope of a line through ticks that are all on one grid is the grid's own.
            mSlope = mSamples < kSamplesNeeded ? mRate.mode : mRate.screen;
            mOn = mSamples < kSamplesNeeded || tick - mLastUse < kStillAfter;
        }
        mClock = now;
    }

    // An app asks for its next vsync at `at`. Returns the tick its frame is made for.
    int64_t request(int64_t at) {
        until(at);
        const int64_t before = mLastRequest;
        mLastRequest = at;
        if (at - before > kStillAfter) {
            mLastUse = at;
            turnOn(at);
        }
        return nextVsyncAfter(mModel, at, mSlope);
    }

    void present(int64_t at) {
        until(at);
        mLastUse = at;
        turnOn(at);
    }

    // The first tick of the host's screen after `at`.
    int64_t blankAfter(int64_t at) const { return nextVsyncAfter(kFirst, at, mRate.screen); }

    bool on() const { return mOn; }
    int64_t ticks = 0;

    static constexpr int64_t kFirst = kSecond;

   private:
    void turnOn(int64_t now) {
        if (mOn) {
            return;
        }
        mOn = true;
        if (mSamples > 0 && mKeepsGrid) {
            mModel = nextVsyncAfter(mModel, now, mSlope) - mSlope;
        }
        mSamples = 0;
        mSlope = mRate.mode;
    }

    const Rate mRate;
    const bool mKeepsGrid;
    int64_t mClock = kFirst;
    int64_t mLastTick = kFirst;
    int64_t mLastUse = kFirst;
    int64_t mLastRequest = 0;
    int64_t mModel = kFirst;
    int64_t mSlope = mRate.mode;
    int mSamples = 0;
    bool mOn = false;
};

int64_t distance(int64_t a, int64_t b) { return a > b ? a - b : b - a; }

// Draws `frames` frames from `at` on, each asked for as the one before is shown. True when every
// frame was made for a tick of the host's screen, within a tenth of a period, and for the next
// one after the frame before it.
bool drawsInStep(Screen& screen, const Rate& rate, int64_t& at, int frames) {
    bool good = true;
    int64_t shown = 0;
    for (int i = 0; i < frames; ++i) {
        const int64_t made = screen.request(at);
        // The screen's own tick that is nearest to the one the frame was made for.
        const int64_t blank = screen.blankAfter(made - rate.screen / 2);
        good = good && distance(made, blank) * 10 <= rate.screen;
        // Neither later than the first tick there was, but for one so near that no frame could
        // be ready for it, nor two frames for one tick.
        good = good && blank - at <= rate.screen + rate.screen / 10;
        good = good && (i == 0 || blank - shown == rate.screen);
        shown = blank;
        at = blank + rate.screen / 4;
        screen.present(at);
    }
    return good;
}

}  // namespace

TEST(nfr3_vsync_stops_after_the_last_frame) {
    for (const Rate& rate : kRates) {
        Screen screen(rate, true);
        int64_t at = 2 * kSecond;
        EXPECT_TRUE(drawsInStep(screen, rate, at, 60));
        EXPECT_TRUE(screen.on());
        const int64_t before = screen.ticks;
        screen.until(at + kHour);
        EXPECT_TRUE(!screen.on());
        EXPECT_TRUE(screen.ticks - before <= kStillAfter / rate.screen + 2);
        // Nothing at all comes from then on.
        const int64_t still = screen.ticks;
        screen.until(at + 2 * kHour);
        EXPECT_EQ(screen.ticks, still);
    }
}

TEST(fr60_vsync_stays_on_while_frames_come) {
    for (const Rate& rate : kRates) {
        Screen screen(rate, true);
        int64_t at = 2 * kSecond;
        EXPECT_TRUE(drawsInStep(screen, rate, at, 20));
        const int64_t before = screen.ticks;
        const int frames = static_cast<int>(20 * kSecond / rate.screen);
        EXPECT_TRUE(drawsInStep(screen, rate, at, frames));
        EXPECT_TRUE(screen.ticks - before >= frames - 1);
    }
}

TEST(fr60_the_first_frames_after_a_still_time_are_in_step) {
    for (const Rate& rate : kRates) {
        for (const int64_t still : {kSecond, 17 * kSecond, kHour, 8 * kHour}) {
            Screen screen(rate, true);
            int64_t at = 2 * kSecond;
            EXPECT_TRUE(drawsInStep(screen, rate, at, 60));
            at += still;
            EXPECT_TRUE(drawsInStep(screen, rate, at, 60));
        }
    }
}

TEST(fr60_a_frame_as_the_ticks_stop_is_in_step) {
    for (const Rate& rate : kRates) {
        // From 700 to 800 ms after the last frame: before, as and after the ticks stop.
        for (int64_t gap = 700 * kMs; gap <= 800 * kMs; gap += kMs / 4) {
            Screen screen(rate, true);
            int64_t at = 2 * kSecond;
            bool good = drawsInStep(screen, rate, at, 30);
            at += gap;
            good = good && drawsInStep(screen, rate, at, 30);
            EXPECT_TRUE(good);
        }
    }
}

TEST(fr60_an_app_that_draws_once_a_second_is_in_step) {
    for (const Rate& rate : kRates) {
        for (const int64_t gap : {700 * kMs, 749 * kMs, 751 * kMs, 800 * kMs, kSecond}) {
            Screen screen(rate, true);
            int64_t at = 2 * kSecond;
            bool good = drawsInStep(screen, rate, at, 30);
            for (int second = 0; second < 3600; ++second) {
                at += gap;
                good = good && drawsInStep(screen, rate, at, 1);
            }
            EXPECT_TRUE(good);
        }
    }
}

TEST(fr60_the_grid_must_be_kept_for_that) {
    // What the tests above would find without it: a 59.94 Hz screen out of step after 8 s.
    Screen screen(kRates[1], false);
    int64_t at = 2 * kSecond;
    EXPECT_TRUE(drawsInStep(screen, kRates[1], at, 60));
    at += 8 * kSecond;
    EXPECT_TRUE(!drawsInStep(screen, kRates[1], at, 1));
}

int main() { return dsa::test::runAll(); }
