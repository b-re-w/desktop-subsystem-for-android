// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// Which guest processes have something in the renderer (dsx_graphics_holders.h), run on the
// build machine.

#include "dsx_graphics_holders.h"
#include "dsx_graphics_memory.h"

#include <cstdio>
#include <cstring>

static int failures = 0;

#define EXPECT(cond)                                                                \
    do {                                                                            \
        if (!(cond)) {                                                              \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                             \
        }                                                                           \
    } while (0)

using dsx::GraphicsHolders;

static const void* device(uintptr_t number) {
    return reinterpret_cast<const void*>(number);
}

static void nfr5_a_process_is_listed_while_it_has_a_device_or_a_color_buffer() {
    GraphicsHolders holders;
    EXPECT(!holders.identified(5, 40, 10101, "com.example.app"));
    EXPECT(holders.list().empty());
    EXPECT(holders.deviceMade(5, device(1)));
    EXPECT((holders.list() ==
            std::vector<GraphicsHolders::Holder>{{40, 10101, "com.example.app", true, false}}));
    // A second device is no news; the last one to go is.
    EXPECT(!holders.deviceMade(5, device(2)));
    EXPECT(!holders.deviceMade(5, device(2)));
    EXPECT(holders.colorBuffers(5, true));
    EXPECT(!holders.colorBuffers(5, true));
    EXPECT(!holders.deviceGone(device(1)));
    EXPECT(holders.deviceGone(device(2)));
    EXPECT(!holders.deviceGone(device(2)));
    EXPECT((holders.list() ==
            std::vector<GraphicsHolders::Holder>{{40, 10101, "com.example.app", false, true}}));
    EXPECT(holders.colorBuffers(5, false));
    EXPECT(holders.list().empty());
}

static void nfr5_a_process_that_ends_has_nothing_left() {
    GraphicsHolders holders;
    holders.identified(5, 40, 10101, "com.example.app");
    holders.deviceMade(5, device(1));
    holders.colorBuffers(5, true);
    EXPECT(holders.ended(5));
    EXPECT(holders.list().empty());
    EXPECT(!holders.ended(5));
    // Its device is destroyed after its pipe closed: nobody's now, and its number may be a new
    // process's.
    EXPECT(!holders.deviceGone(device(1)));
    holders.identified(6, 41, 10102, "com.example.other");
    EXPECT(holders.deviceMade(6, device(1)));
    EXPECT(holders.list().size() == 1 && holders.list()[0].pid == 41);
}

static void nfr1_only_a_process_that_said_who_it_is_is_listed() {
    GraphicsHolders holders;
    // The renderer's own device, and the hwcomposer, which says nothing.
    EXPECT(!holders.deviceMade(0, device(1)));
    EXPECT(!holders.colorBuffers(0, true));
    EXPECT(!holders.colorBuffers(3, true));
    EXPECT(holders.list().empty());
    // One that says it after it opened a buffer is listed from then.
    EXPECT(holders.identified(3, 12, 1000, "/system/bin/surfaceflinger"));
    EXPECT(holders.list().size() == 1);
}

// pr3: the identity word stays 64 bytes, and one from a guest that did not say its user reads
// as a user that is not known.
static void pr3_the_identity_word_carries_the_user_in_the_place_of_the_names_end() {
    static_assert(sizeof(dsx::ProcessIdentity) == 64, "the word's size");
    struct Before {
        uint32_t op;
        uint32_t pid;
        char name[56];
    } before = {};
    std::strcpy(before.name, "com.example.app");
    dsx::ProcessIdentity read = {};
    std::memcpy(&read, &before, sizeof(read));
    EXPECT(std::strcmp(read.name, "com.example.app") == 0);
    EXPECT(read.uid == 0);
}

int main() {
    nfr5_a_process_is_listed_while_it_has_a_device_or_a_color_buffer();
    nfr5_a_process_that_ends_has_nothing_left();
    nfr1_only_a_process_that_said_who_it_is_is_listed();
    pr3_the_identity_word_carries_the_user_in_the_place_of_the_names_end();
    if (failures) {
        std::fprintf(stderr, "%d failure(s)\n", failures);
        return 1;
    }
    std::puts("graphics holders: ok");
    return 0;
}
