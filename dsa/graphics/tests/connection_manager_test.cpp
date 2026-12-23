// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// A guest thread's connection to the host renderer, from its first call until it ends: the
// connection manager of the patched Mesa tree over fake_transports.h, run on the build machine.

#include "GfxStreamConnectionManager.h"

#include <cstdio>
#include <thread>

static int failures = 0;

#define EXPECT(cond)                                                                \
    do {                                                                            \
        if (!(cond)) {                                                              \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                             \
        }                                                                           \
    } while (0)

static GfxStreamConnectionManager* connection() {
    return GfxStreamConnectionManager::getThreadLocalInstance(GFXSTREAM_TRANSPORT_HYPERV_SOCKET,
                                                              kCapsetGfxStreamVulkan);
}

static GfxStreamConnectionManager* withoutStream() {
    return GfxStreamConnectionManager::threadLocalWithoutStream(GFXSTREAM_TRANSPORT_HYPERV_SOCKET,
                                                                kCapsetGfxStreamVulkan);
}

static void begin() {
    FakeStream::sAnswers = true;
    FakeStream::sConnected = 0;
    std::lock_guard<std::mutex> lock(FakeStream::sMutex);
    FakeStream::sReceived.clear();
}

static void nfr5_a_thread_whose_first_call_finds_no_renderer_has_something_to_call() {
    begin();
    FakeStream::sAnswers = false;
    std::thread([] {
        EXPECT(connection() == nullptr);
        EXPECT(GfxStreamConnectionManager::threadLocalInstance() == nullptr);
        GfxStreamConnectionManager* instead = withoutStream();
        EXPECT(instead != nullptr && instead->getStream() == nullptr);

        // The renderer is there again. A call that uses the other one goes on with it.
        FakeStream::sAnswers = true;
        GfxStreamConnectionManager* connected = connection();
        EXPECT(connected != nullptr && connected->getStream() != nullptr);
        EXPECT(GfxStreamConnectionManager::threadLocalInstance() == connected);
        EXPECT(withoutStream() == instead);
    }).join();
    EXPECT(FakeStream::sConnected == 1);
}

static void nfr5_asking_for_a_threads_connection_makes_none() {
    begin();
    std::thread([] {
        EXPECT(GfxStreamConnectionManager::threadLocalInstance() == nullptr);
    }).join();
    EXPECT(FakeStream::sConnected == 0);
}

int main() {
    nfr5_a_thread_whose_first_call_finds_no_renderer_has_something_to_call();
    nfr5_asking_for_a_threads_connection_makes_none();
    if (failures) {
        std::fprintf(stderr, "%d expectations failed\n", failures);
        return 1;
    }
    std::printf("connection manager: ok\n");
    return 0;
}
