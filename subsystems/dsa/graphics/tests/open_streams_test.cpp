// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The sockets of the guest process's streams to the host renderer, and what happens to the older
// ones when the process starts over (dsx_open_streams.h), run on the build machine.

#include "dsx_open_streams.h"

#include <cerrno>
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

// A stream to a renderer: the guest's end, and the end the renderer reads.
struct Connection {
    dsx::OpenStream stream;
    int guest = -1;
    int host = -1;

    void connect() {
        int ends[2];
        EXPECT(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, ends) == 0);
        guest = ends[0];
        host = ends[1];
        stream.connected(guest);
    }
    ~Connection() {
        stream.closing();
        if (guest >= 0) close(guest);
        if (host >= 0) close(host);
    }
    // Whether the renderer sees the end of the connection now, rather than an open one.
    bool endedAtTheHost() const {
        char byte;
        return recv(host, &byte, 1, MSG_DONTWAIT) == 0;
    }
    bool sends() const { return send(guest, "x", 1, MSG_NOSIGNAL) == 1; }
};

static void nfr5_starting_over_closes_the_connections_of_idle_threads() {
    dsx::StreamGenerations::beginNew();
    Connection idle;
    idle.connect();
    EXPECT(!idle.endedAtTheHost());
    dsx::StreamGenerations::beginNew();
    Connection fresh;
    fresh.connect();

    dsx::OpenStream::hangUpOlder();
    // The socket itself is gone, not only its two directions, though its owner has not looked.
    EXPECT(idle.endedAtTheHost());
    EXPECT(!idle.sends());
    EXPECT(errno == ENOTSOCK);
    // The new generation's connection stays.
    EXPECT(!fresh.endedAtTheHost());
    EXPECT(fresh.sends());
}

static void nfr5_the_owner_still_has_its_descriptor_to_close() {
    dsx::StreamGenerations::beginNew();
    Connection idle;
    idle.connect();
    dsx::StreamGenerations::beginNew();
    dsx::OpenStream::hangUpOlder();
    // The number is still taken, so no other file of the process gets it meanwhile.
    EXPECT(fcntl(idle.guest, F_GETFD) == FD_CLOEXEC);
    // A stream that is being closed is not touched any more.
    Connection closed;
    closed.connect();
    closed.stream.closing();
    dsx::StreamGenerations::beginNew();
    dsx::OpenStream::hangUpOlder();
    EXPECT(closed.sends());
}

static void nfr5_a_connection_made_while_the_process_starts_over_is_hung_up() {
    dsx::StreamGenerations::beginNew();
    Connection late;
    dsx::StreamGenerations::beginNew();
    dsx::OpenStream::hangUpOlder();
    late.connect();
    EXPECT(late.endedAtTheHost());
    EXPECT(!late.sends());
}

static void nfr5_a_thread_that_waits_for_an_answer_wakes() {
    dsx::StreamGenerations::beginNew();
    Connection waiting;
    waiting.connect();
    ssize_t received = 1;
    std::thread owner([&] {
        char byte;
        received = recv(waiting.guest, &byte, 1, 0);
    });
    dsx::StreamGenerations::beginNew();
    dsx::OpenStream::hangUpOlder();
    owner.join();
    // The end, or no socket when it had not begun to wait.
    EXPECT(received <= 0);
}

int main() {
    nfr5_starting_over_closes_the_connections_of_idle_threads();
    nfr5_the_owner_still_has_its_descriptor_to_close();
    nfr5_a_connection_made_while_the_process_starts_over_is_hung_up();
    nfr5_a_thread_that_waits_for_an_answer_wakes();
    if (failures) {
        std::fprintf(stderr, "%d expectations failed\n", failures);
        return 1;
    }
    std::printf("open streams: ok\n");
    return 0;
}
