// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Reaching the host renderer again: a broken connection is tried again at once, and a try
// that finds nobody waits for the host's word that it listens again, not for a timer.

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <memory>
#include <mutex>

#include "fake_port_news.h"
#include "reconnector.h"
#include "test_main.h"

using namespace dsa::hwc;
using dsa::device_ports::FakePortNews;

namespace {

constexpr auto kWithin = std::chrono::seconds(5);

// A host that answers or not as the test says, and counts the tries and the frames asked for.
struct Host {
    std::mutex lock;
    std::condition_variable changed;
    bool answers = false;
    int tries = 0;
    int refreshes = 0;

    bool connect() {
        std::lock_guard<std::mutex> held(lock);
        ++tries;
        changed.notify_all();
        return answers;
    }

    void refresh() {
        std::lock_guard<std::mutex> held(lock);
        ++refreshes;
        changed.notify_all();
    }

    void answer(bool now) {
        std::lock_guard<std::mutex> held(lock);
        answers = now;
    }

    template <typename Pred>
    bool waitFor(Pred pred) {
        std::unique_lock<std::mutex> held(lock);
        return changed.wait_for(held, kWithin, pred);
    }
};

}  // namespace

TEST(nfr5_a_window_manager_that_listens_again_is_reached_without_a_timer) {
    Host host;
    FakePortNews news;
    {
        Reconnector reconnector([&] { return host.connect(); }, [&] { host.refresh(); }, [] {},
                                news);
        // Nobody listens: one try, then it waits for the host's word.
        EXPECT_TRUE(news.waitForWaiter(kWithin));
        EXPECT_TRUE(host.waitFor([&] { return host.tries == 1; }));
        // A word with nobody listening yet is one more try, and another wait.
        news.portListening();
        EXPECT_TRUE(host.waitFor([&] { return host.tries == 2; }));
        EXPECT_TRUE(news.waitForWaiter(kWithin));
        // The window manager listens again and says so: reached, and a frame is asked for.
        host.answer(true);
        news.portListening();
        EXPECT_TRUE(host.waitFor([&] { return host.tries == 3 && host.refreshes == 1; }));
    }
    // Waiting for nothing else, it tried exactly as often as it was told to.
    EXPECT_EQ(host.tries, 3);
}

TEST(nfr5_a_renderer_that_ended_is_reached_again_at_once) {
    Host host;
    host.answer(true);
    FakePortNews news;
    Reconnector reconnector([&] { return host.connect(); }, [&] { host.refresh(); }, [] {},
                            news);
    EXPECT_TRUE(host.waitFor([&] { return host.tries == 1 && host.refreshes == 1; }));
    // The renderer ended and the window manager still listens for the next one: the break
    // alone is the cue, with no word from the host.
    reconnector.lost();
    EXPECT_TRUE(host.waitFor([&] { return host.tries == 2 && host.refreshes == 2; }));
}

TEST(nfr5_a_frame_is_asked_for_at_the_time_named) {
    Host host;
    host.answer(true);
    FakePortNews news;
    Reconnector reconnector([&] { return host.connect(); }, [&] { host.refresh(); }, [] {},
                            news);
    EXPECT_TRUE(host.waitFor([&] { return host.refreshes == 1; }));
    const auto now = std::chrono::duration_cast<std::chrono::milliseconds>(
                         std::chrono::steady_clock::now().time_since_epoch())
                         .count();
    reconnector.refreshAt(now + 20);
    EXPECT_TRUE(host.waitFor([&] { return host.refreshes == 2; }));
    EXPECT_EQ(host.tries, 1);
}

TEST(nfr5_stopping_ends_a_wait_for_the_host) {
    Host host;
    FakePortNews news;
    auto reconnector = std::make_unique<Reconnector>([&] { return host.connect(); },
                                                     [&] { host.refresh(); }, [] {}, news);
    EXPECT_TRUE(news.waitForWaiter(kWithin));
    // Returns only once the thread has stopped waiting.
    reconnector.reset();
    EXPECT_EQ(host.refreshes, 0);
}

int main() { return dsa::test::runAll(); }
