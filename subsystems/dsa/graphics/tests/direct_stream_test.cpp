// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The guest stream a render thread reads and answers itself (dsx_direct_stream.h, patch 0053).

#include "dsx_direct_stream.h"

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

static int failures = 0;

#define EXPECT(cond)                                                                 \
    do {                                                                             \
        if (!(cond)) {                                                               \
            std::fprintf(stderr, "%s:%d: expected %s\n", __FILE__, __LINE__, #cond); \
            ++failures;                                                              \
        }                                                                            \
    } while (0)

// A socket that takes at most `chunk` bytes a write and gives at most `chunk` a read, as a
// stream socket may.
struct FakeSocket {
    std::string sent;
    std::string incoming;
    size_t chunk = 3;
    int reads = 0;
    int writes = 0;
    bool broken = false;

    static int read(void* user, void* buffer, size_t count) {
        auto* socket = static_cast<FakeSocket*>(user);
        socket->reads++;
        if (socket->incoming.empty()) return -1;
        size_t n = count < socket->chunk ? count : socket->chunk;
        if (n > socket->incoming.size()) n = socket->incoming.size();
        std::memcpy(buffer, socket->incoming.data(), n);
        socket->incoming.erase(0, n);
        return static_cast<int>(n);
    }
    static int write(void* user, const void* buffer, size_t count) {
        auto* socket = static_cast<FakeSocket*>(user);
        socket->writes++;
        if (socket->broken) return -1;
        const size_t n = count < socket->chunk ? count : socket->chunk;
        socket->sent.append(static_cast<const char*>(buffer), n);
        return static_cast<int>(n);
    }
};

static void pr3_an_answer_goes_whole_however_the_socket_cuts_it() {
    FakeSocket socket;
    const dsx::DirectStream stream{FakeSocket::read, FakeSocket::write, &socket};
    EXPECT(dsx::writeAll(stream, "VkResult", 8));
    EXPECT(socket.sent == "VkResult");
    EXPECT(socket.writes == 3);
    EXPECT(dsx::writeAll(stream, "", 0));
    EXPECT(socket.writes == 3);

    socket.broken = true;
    EXPECT(!dsx::writeAll(stream, "lost", 4));
}

static void pr3_a_read_takes_what_one_call_gives_and_waits_for_no_more() {
    FakeSocket socket;
    socket.incoming = "commands";
    const dsx::DirectStream stream{FakeSocket::read, FakeSocket::write, &socket};
    char buffer[16] = {};
    // One call, whatever the caller wanted: the render thread decodes what came and asks again.
    EXPECT(dsx::readSome(stream, buffer, sizeof(buffer)) == 3);
    EXPECT(std::memcmp(buffer, "com", 3) == 0);
    EXPECT(socket.reads == 1);
    EXPECT(dsx::readSome(stream, buffer, 0) == 0);
    EXPECT(socket.reads == 1);
    EXPECT(dsx::readSome(stream, buffer, 2) == 2);
    EXPECT(std::memcmp(buffer, "ma", 2) == 0);
    // The end of the stream reads as nothing, which ends the render thread's channel.
    socket.incoming.clear();
    EXPECT(dsx::readSome(stream, buffer, sizeof(buffer)) == 0);
}

static void pr3_a_render_thread_finds_its_channels_stream_and_no_other() {
    dsx::DirectStreams streams;
    FakeSocket first;
    FakeSocket second;
    const dsx::DirectStream a{FakeSocket::read, FakeSocket::write, &first};
    const dsx::DirectStream b{FakeSocket::read, FakeSocket::write, &second};
    int channelA = 0;
    int channelB = 0;

    dsx::DirectStreamLookup lookup;
    // Before the embedder registers it, the render thread reads its channel as before.
    EXPECT(lookup.get(&channelA, streams) == nullptr);
    streams.add(&channelA, &a);
    streams.add(&channelB, &b);
    EXPECT(lookup.get(&channelA, streams) == &a);
    // Once found it is kept: the stream outlives the render thread, which asks no more.
    streams.remove(&channelA);
    EXPECT(lookup.get(&channelA, streams) == &a);
    // Another channel is looked up afresh.
    EXPECT(lookup.get(&channelB, streams) == &b);
    streams.remove(&channelB);
    EXPECT(streams.size() == 0);
}

static void pr3_the_streams_are_one_table_for_the_renderer() {
    EXPECT(&dsx::directStreams() == &dsx::directStreams());
}

int main() {
    pr3_an_answer_goes_whole_however_the_socket_cuts_it();
    pr3_a_read_takes_what_one_call_gives_and_waits_for_no_more();
    pr3_a_render_thread_finds_its_channels_stream_and_no_other();
    pr3_the_streams_are_one_table_for_the_renderer();
    if (failures) {
        std::fprintf(stderr, "direct_stream_test: %d failure(s)\n", failures);
        return 1;
    }
    std::printf("direct_stream_test: ok\n");
    return 0;
}
