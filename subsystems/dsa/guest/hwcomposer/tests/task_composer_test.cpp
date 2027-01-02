// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The composer over a fake host renderer: what it keeps when SurfaceFlinger, its one client,
// starts again while the composer lives on. The new client numbers its layers from the start
// again, and the framework that starts with it has tasks of its own.

#include "task_composer.h"

#include <condition_variable>
#include <cstring>
#include <mutex>
#include <set>
#include <utility>
#include <vector>

#include "test_main.h"

using namespace dsa::hwc;

namespace {

// What the fake host was asked.
struct FakeHost {
    std::mutex mutex;
    std::condition_variable changed;
    // Whether the renderer takes connections.
    bool listens = false;
    int refreshes = 0;
    uint32_t nextColorBuffer = 1;
    std::set<uint32_t> displays;
    std::vector<uint32_t> postedTo;
    // The last request's damage, relative to its task.
    Rect damage;
    int stagingReleases = 0;
};

FakeHost gHost;

}  // namespace

namespace dsa::hwc {

struct HostRenderer::Connection {};

void HostRenderer::ConnectionDeleter::operator()(Connection* connection) const { delete connection; }

HostRenderer::HostRenderer() = default;
HostRenderer::~HostRenderer() = default;

HostRenderer::ConnectionPtr HostRenderer::open() {
    std::unique_lock<std::mutex> lock(gHost.mutex);
    gHost.changed.wait(lock, [] { return gHost.listens; });
    return ConnectionPtr(new Connection());
}

void HostRenderer::adopt(ConnectionPtr connection) {
    mConnection = std::move(connection);
    ++mGeneration;
    mHostYuv = 0;
    mHostGuardsTargets = 1;
}

bool HostRenderer::connected() const { return mConnection != nullptr; }
bool HostRenderer::hostHasYuv() { return mHostYuv == 1; }
bool HostRenderer::hostGuardsComposeTargets() { return mHostGuardsTargets == 1; }

uint32_t HostRenderer::openSharedColorBuffer(const BufferRef& buffer) {
    return 0x80000000u | buffer.id;
}

uint32_t HostRenderer::createColorBuffer(uint32_t, uint32_t) {
    std::lock_guard<std::mutex> lock(gHost.mutex);
    return gHost.nextColorBuffer++;
}

void HostRenderer::closeColorBuffer(uint32_t) {}

bool HostRenderer::createDisplay(uint32_t displayId, uint32_t, uint32_t) {
    std::lock_guard<std::mutex> lock(gHost.mutex);
    return gHost.displays.insert(displayId).second;
}

bool HostRenderer::resizeDisplay(uint32_t, uint32_t, uint32_t) { return true; }

void HostRenderer::destroyDisplay(uint32_t displayId) {
    std::lock_guard<std::mutex> lock(gHost.mutex);
    gHost.displays.erase(displayId);
}

ComposeResult HostRenderer::compose(const std::vector<uint8_t>& request) {
    WireComposeDamage trailer{};
    std::memcpy(&trailer, request.data() + request.size() - sizeof(trailer), sizeof(trailer));
    std::lock_guard<std::mutex> lock(gHost.mutex);
    gHost.damage =
        Rect{trailer.rect.left, trailer.rect.top, trailer.rect.right, trailer.rect.bottom};
    return ComposeResult::Composed;
}

void HostRenderer::post(uint32_t displayId, uint32_t) {
    std::lock_guard<std::mutex> lock(gHost.mutex);
    gHost.postedTo.push_back(displayId);
}

void HostRenderer::releaseStaging() {
    std::lock_guard<std::mutex> lock(gHost.mutex);
    ++gHost.stagingReleases;
}

CpuUploads::CpuUploads() : mMappings([](const BufferMappings::Mapping&) {}) {}

bool CpuUploads::upload(HostRenderer&, uint32_t, const BufferRef&, bool, int64_t, dsx::RowBand,
                        bool) {
    return true;
}

bool CpuUploads::holdsPicture(HostRenderer&, const BufferRef&) const { return true; }

// The task and its display, as the control channel would carry them.
std::vector<uint8_t> encodeTaskFrames(int32_t task, uint32_t displayId) {
    return {static_cast<uint8_t>(task), static_cast<uint8_t>(displayId)};
}

}  // namespace dsa::hwc

namespace {

using Announced = std::vector<std::vector<uint8_t>>;

const Rect kBounds{100, 50, 740, 530};

// A composer connected to the fake host, and what it announced on the control channel.
class ConnectedComposer {
   public:
    ConnectedComposer() {
        {
            std::lock_guard<std::mutex> lock(gHost.mutex);
            gHost.refreshes = 0;
            gHost.displays.clear();
            gHost.postedTo.clear();
        }
        tasks.setSender([this](const std::vector<uint8_t>& frame) { announced.push_back(frame); });
        tasks.setRefreshRequest([] {
            std::lock_guard<std::mutex> lock(gHost.mutex);
            ++gHost.refreshes;
            gHost.changed.notify_all();
        });
        std::unique_lock<std::mutex> lock(gHost.mutex);
        gHost.listens = true;
        gHost.changed.notify_all();
        // The composer asks for a frame once it is connected.
        gHost.changed.wait(lock, [] { return gHost.refreshes > 0; });
        gHost.listens = false;
    }

    // SurfaceFlinger presents one layer that fills kBounds, with a new picture in `buffer` that
    // differs from the layer's last one in the rows `damage`.
    void present(int64_t layerId, uint32_t buffer, dsx::RowBand damage) {
        Frame frame;
        frame.display = Rect{0, 0, 2000, 2000};
        FrameLayer layer;
        layer.id = layerId;
        layer.buffer.id = buffer;
        layer.buffer.width = 640;
        layer.buffer.height = 480;
        layer.frame = kBounds;
        layer.crop = FRect{0, 0, 640, 480};
        layer.newPicture = true;
        layer.damage = damage;
        layer.damageKnown = true;
        frame.layers.push_back(std::move(layer));
        frame.liveBuffers.insert(buffer);
        tasks.present(frame);
        tasks.drain();
    }

    // Written on the composer's thread, read once it is drained.
    Announced announced;
    TaskComposer tasks;
};

}  // namespace

TEST(fr3_a_second_clients_task_in_the_place_of_an_ended_one_gets_its_own_frames) {
    ConnectedComposer composer;
    composer.tasks.guestWindowUpdated(TaskUpdate{4, kBounds, false});
    composer.present(1, 10, dsx::RowBand{0, 480});
    EXPECT_EQ(composer.announced, (Announced{{4, 1}}));
    EXPECT_EQ(gHost.postedTo, (std::vector<uint32_t>{1}));

    // SurfaceFlinger and the framework end, and the daemon says task 4 went with its agent.
    composer.tasks.taskEnded(4);
    EXPECT_TRUE(gHost.displays.empty());

    // The new client's first layer has the ID of the last one's, and the new task has the
    // bounds and gets the display of the ended one.
    composer.tasks.clientConnected();
    composer.tasks.guestWindowUpdated(TaskUpdate{5, kBounds, false});
    composer.present(1, 11, dsx::RowBand{0, 480});
    EXPECT_EQ(composer.announced, (Announced{{4, 1}, {5, 1}}));
    EXPECT_EQ(gHost.displays, (std::set<uint32_t>{1}));
    EXPECT_EQ(gHost.postedTo, (std::vector<uint32_t>{1, 1}));
}

TEST(fr3_a_second_clients_layer_is_not_taken_for_the_first_clients_of_the_same_id) {
    ConnectedComposer composer;
    composer.tasks.guestWindowUpdated(TaskUpdate{4, kBounds, false});
    composer.present(1, 10, dsx::RowBand{0, 480});
    // One client: only the rows its picture changed.
    composer.present(1, 11, dsx::RowBand{0, 16});
    EXPECT_TRUE(gHost.damage == (Rect{0, 0, 640, 16}));

    // The next picture is another client's: what of the window's frame it changes is not known.
    composer.tasks.clientConnected();
    composer.present(1, 12, dsx::RowBand{0, 16});
    EXPECT_TRUE(gHost.damage == (Rect{0, 0, 640, 480}));
}

TEST(nfr1_a_dark_display_holds_no_memory_shared_with_the_host) {
    // Held on, it stayed with a renderer that rested until the hwcomposer met the next one.
    ConnectedComposer composer;
    gHost.stagingReleases = 0;
    composer.tasks.displayOff();
    EXPECT_EQ(gHost.stagingReleases, 1);
}

int main() { return dsa::test::runAll(); }
