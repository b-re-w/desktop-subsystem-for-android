// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// What the renderer's log says of its start (dsx_start_steps.h), run on the build machine.

#include "dsx_start_steps.h"

#include <cstdio>
#include <string>

static int failures = 0;

#define EXPECT(cond)                                                                \
    do {                                                                            \
        if (!(cond)) {                                                              \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                             \
        }                                                                           \
    } while (0)

using std::chrono::microseconds;
using std::chrono::milliseconds;

// nfr4: each step has the time since the one before it, in the order they were done.
static void nfr4_each_step_of_the_start_has_its_own_time() {
    dsx::StartSteps steps;
    const auto began = dsx::StartSteps::Clock::now();
    steps.begin(began);
    steps.done("instance", began + milliseconds(20));
    steps.done("device", began + milliseconds(70) + microseconds(900));
    EXPECT(steps.end() == "instance 20 ms, device 50 ms");
}

// nfr4: a device that is made again after a GPU reset goes by the same places, and notes nothing.
static void nfr4_nothing_is_noted_but_during_the_start() {
    dsx::StartSteps steps;
    steps.done("before");
    steps.begin();
    steps.end();
    steps.done("after");
    EXPECT(steps.end().empty());
}

int main() {
    nfr4_each_step_of_the_start_has_its_own_time();
    nfr4_nothing_is_noted_but_during_the_start();
    return failures == 0 ? 0 : 1;
}
