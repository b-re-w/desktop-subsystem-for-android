// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The wait for the host's renderer, with a socket for each of its devices: a byte in it says that
// the program is there, and its other end closed that the program went away.

#include "renderer_watch.h"

#include <sys/eventfd.h>
#include <sys/socket.h>

#include <atomic>
#include <chrono>
#include <thread>

#include "test_main.h"

using namespace dsa::hwc;
using Said = RendererWatch::Said;

namespace {

struct Programs {
    Programs() : asked(eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK)) {
        std::vector<UniqueFd> devices;
        for (UniqueFd& program : programs) {
            int ends[2] = {-1, -1};
            EXPECT_EQ(socketpair(AF_UNIX, SOCK_STREAM, 0, ends), 0);
            devices.emplace_back(ends[0]);
            program.reset(ends[1]);
        }
        watch.emplace(std::move(devices));
    }

    void listen(int program) { EXPECT_EQ(write(programs[program].get(), "x", 1), 1); }

    UniqueFd asked;
    UniqueFd programs[2];
    std::optional<RendererWatch> watch;
};

}  // namespace

TEST(nfr5_a_renderer_is_ready_when_each_of_its_programs_is_there) {
    Programs host;
    host.listen(0);
    std::atomic<bool> done{false};
    std::thread waiter([&] {
        EXPECT_TRUE(host.watch->untilReady(host.asked.get()) == Said::kReady);
        done = true;
    });
    std::this_thread::sleep_for(std::chrono::milliseconds(200));
    EXPECT_TRUE(!done);
    host.listen(1);
    waiter.join();
}

TEST(nfr5_a_renderer_that_is_there_and_refuses_is_not_asked_again_until_something_changes) {
    Programs host;
    host.listen(0);
    host.listen(1);
    EXPECT_TRUE(host.watch->untilReady(host.asked.get()) == Said::kReady);
    std::atomic<bool> done{false};
    std::thread waiter([&] {
        EXPECT_TRUE(host.watch->untilGone(host.asked.get()) == Said::kGone);
        done = true;
    });
    std::this_thread::sleep_for(std::chrono::milliseconds(200));
    EXPECT_TRUE(!done);
    host.programs[1].reset();
    waiter.join();
    // One that went away before it was waited for is not missed.
    EXPECT_TRUE(host.watch->untilGone(host.asked.get()) == Said::kGone);
    EXPECT_TRUE(host.watch->untilReady(host.asked.get()) == Said::kGone);
}

TEST(nfr5_a_frame_or_the_end_of_the_composer_wakes_the_wait_once) {
    Programs host;
    askWatch(host.asked.get());
    EXPECT_TRUE(host.watch->untilReady(host.asked.get()) == Said::kAsked);
    askWatch(host.asked.get());
    askWatch(host.asked.get());
    EXPECT_TRUE(host.watch->untilGone(host.asked.get()) == Said::kAsked);
    pollfd left{host.asked.get(), POLLIN, 0};
    EXPECT_EQ(poll(&left, 1, 0), 0);
}

int main() { return dsa::test::runAll(); }
