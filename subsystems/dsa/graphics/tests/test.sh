#!/usr/bin/env bash
# Builds and runs the guest graphics transport's tests on the build machine, against the
# patched upstream trees subsystems/dsa/graphics/fetch.sh placed in the scratch directory.
#
#   subsystems/dsa/graphics/tests/test.sh [scratch-dir]
#
# Needs a C++17 compiler. Output goes to the scratch directory.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
# The headers the guest driver and the host renderer share, and the renderer's own.
include="$root/dsx/hal/graphics/include"
host="$root/dsx/hal/graphics/renderer"
scratch="$(cd "${1:-$root/.scratch}" && pwd)"
out="$scratch/graphics-tests"
cxx="${CXX:-c++}"

rm -rf "$out"
mkdir -p "$out"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/shadow_blocks_test.cpp" -o "$out/shadow_blocks_test"
"$out/shadow_blocks_test"

# Which pages of its copies the app wrote, as the kernel tracks them (guest/mesa 0014), against
# a fake kernel and, where it allows, the kernel the tests run on.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/dirty_pages_test.cpp" -o "$out/dirty_pages_test"
"$out/dirty_pages_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/shadow_record_test.cpp" -o "$out/shadow_record_test"
"$out/shadow_record_test"

# The guard on what host-visible memory adds to a resized window's wait for a frame.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/readback_latency_test.cpp" -o "$out/readback_latency_test"
"$out/readback_latency_test"

# The guest stream the render thread reads and answers itself (host patch 0053).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/direct_stream_test.cpp" -o "$out/direct_stream_test"
"$out/direct_stream_test"

# Which grants of the shared graphics memory need no flush or invalidate (host patch 0054,
# guest/mesa 0020).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/shared_coherence_test.cpp" -o "$out/shared_coherence_test"
"$out/shared_coherence_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/shadow_memory_test.cpp" -o "$out/shadow_memory_test"
"$out/shadow_memory_test"

# The memory types the guest reports without shared memory, and which of them are read back
# when the app's work finishes (guest/mesa 0012).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/memory_types_test.cpp" -o "$out/memory_types_test"
"$out/memory_types_test"

# What the guest driver does when its streams to the renderer end (guest/mesa 0001 and 0031),
# with several threads taking sequence numbers while the process starts over.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/lost_stream_test.cpp" -o "$out/lost_stream_test"
"$out/lost_stream_test"

# The connections of the streams that ended (guest/gfxstream 0006).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/open_streams_test.cpp" -o "$out/open_streams_test"
"$out/open_streams_test"

# The order the renderer runs a process's calls in, and when it stops waiting (host patch 0062).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/sequence_number_test.cpp" -o "$out/sequence_number_test"
"$out/sequence_number_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/cpu_readback_test.cpp" -o "$out/cpu_readback_test"
"$out/cpu_readback_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/cpu_upload_test.cpp" -o "$out/cpu_upload_test"
"$out/cpu_upload_test"

# When the host renderer composes a YUV ColorBuffer, and which uploads it refuses (patch 0045).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/yuv_pictures_test.cpp" -o "$out/yuv_pictures_test"
"$out/yuv_pictures_test"

# How long a process keeps a gralloc buffer's host ColorBuffer open (guest/mesa 0013).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/color_buffer_refs_test.cpp" -o "$out/color_buffer_refs_test"
"$out/color_buffer_refs_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/spare_pages_test.cpp" -o "$out/spare_pages_test"
"$out/spare_pages_test"

# When a render thread's Vulkan reply buffer goes back to its normal size (patch 0028).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/reply_buffer_test.cpp" -o "$out/reply_buffer_test"
"$out/reply_buffer_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$host" \
    "$here/frame_crop_test.cpp" -o "$out/frame_crop_test"

# Why a task window's texture could not be imported, and the switch to reading frames back.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$host" \
    "$here/window_import_test.cpp" -o "$out/window_import_test"
"$out/window_import_test"
"$out/frame_crop_test"

# The textures a task window's frames take turns between are imported once each.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$host" \
    "$here/window_textures_test.cpp" -o "$out/window_textures_test"
"$out/window_textures_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$host" \
    "$here/copy_wait_test.cpp" -o "$out/copy_wait_test"
"$out/copy_wait_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/copy_bands_test.cpp" -o "$out/copy_bands_test"
"$out/copy_bands_test"

"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/device_remake_test.cpp" -o "$out/device_remake_test"
"$out/device_remake_test"

# Which GPUs get linear RGB ColorBuffers, so an app's clears reach every reader (patch 0035).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/color_buffer_tiling_test.cpp" -o "$out/color_buffer_tiling_test"
"$out/color_buffer_tiling_test"

# Which query a ColorBuffer format is made with where the driver refuses gfxstream's own (patch
# 0056).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/color_buffer_formats_test.cpp" -o "$out/color_buffer_formats_test"
"$out/color_buffer_formats_test"

# Which guest physical device is the renderer's, with or without a device UUID (patch 0057).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/device_match_test.cpp" -o "$out/device_match_test"
"$out/device_match_test"

# The graphics memory the host shares with the guest: the renderer's grants and the guest
# kernel's side of them, over a fake region (patch 0037, guest/mesa 0015).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/graphics_memory_test.cpp" -o "$out/graphics_memory_test"
"$out/graphics_memory_test"

# A guest process's files of the device for it, over a kernel whose renderer comes and goes.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/graphics_memory_device_test.cpp" -o "$out/graphics_memory_device_test"
"$out/graphics_memory_device_test"

# How a guest's buffer is made where its memory may be a grant of the shared graphics memory:
# with the host-allocation handle type only where that costs it no memory type (patch 0055).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/buffer_import_test.cpp" -o "$out/buffer_import_test"
"$out/buffer_import_test"

# The guest driver's own line for each grant over 16 MiB (guest/mesa 0019).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/driver_memory_test.cpp" -o "$out/driver_memory_test"
"$out/driver_memory_test"

# Why each allocation on a guest's device is what it is, for the renderer's list (patch 0048).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/allocation_note_test.cpp" -o "$out/allocation_note_test"
"$out/allocation_note_test"

# When the renderer trims what a guest's device left behind (patch 0049, dsx_gfx_memory.cpp).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/device_gone_trim_test.cpp" -o "$out/device_gone_trim_test"
"$out/device_gone_trim_test"

# When the renderer's trim thread looks: with no new work it sleeps with no time limit
# (dsx_trim_wake.h, dsx_gfx_memory.cpp).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -pthread -I"$include" \
    "$here/trim_wake_test.cpp" -o "$out/trim_wake_test"
"$out/trim_wake_test"

# Which guest processes have something in the renderer, so an idle one does not end under them
# (host patch 0061).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/graphics_holders_test.cpp" -o "$out/graphics_holders_test"
"$out/graphics_holders_test"

# The memory heaps and types the host renderer reports to the guest (patch 0051).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/host_memory_view_test.cpp" -o "$out/host_memory_view_test"
"$out/host_memory_view_test"

# What an app's window surface costs in stencil on the GPU, for the renderer's log.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/stencil_format_test.cpp" -o "$out/stencil_format_test"
"$out/stencil_format_test"

# What the log says of the renderer's start.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/start_steps_test.cpp" -o "$out/start_steps_test"
"$out/start_steps_test"

# What the renderer does when the GPU driver refuses a guest's pipeline: made again without the
# app's pipeline cache, or the app's device reported lost, and one log line per process.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/pipeline_failure_test.cpp" -o "$out/pipeline_failure_test"
"$out/pipeline_failure_test"

# The YCbCr conversions and samplers of a guest app, fitted to what the host GPU offers for both
# tilings (the renderer's wrapper of every device's table).
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/ycbcr_conversion_test.cpp" -o "$out/ycbcr_conversion_test"
"$out/ycbcr_conversion_test"

# The shaders of a guest app that Intel's Windows driver refuses beside a video sampler, changed
# to fetch texels without a sampler.
"$cxx" -std=c++17 -O2 -Wall -Wextra -Werror -I"$include" \
    "$here/texel_fetch_test.cpp" -o "$out/texel_fetch_test"
"$out/texel_fetch_test"

# The upstream headers are not ours to warn about.
upstream=(
    -isystem "$scratch/gfxstream/guest/OpenglSystemCommon"
    -isystem "$scratch/mesa3d/src/gfxstream/guest/iostream/include"
    -isystem "$scratch/system_core/libcutils/include"
    -isystem "$scratch/system_logging/liblog/include"
)

"$cxx" -std=c++17 "${upstream[@]}" -I"$root/subsystems/dsa/guest/device_ports" -I"$include" -c \
    "$scratch/gfxstream/guest/OpenglSystemCommon/HvSocketStream.cpp" -o "$out/HvSocketStream.o"
"$cxx" -std=c++17 -Wall -Wextra -Werror -pthread "${upstream[@]}" -I"$include" \
    "$here/hvsocket_stream_test.cpp" "$out/HvSocketStream.o" -o "$out/hvsocket_stream_test"
"$out/hvsocket_stream_test"

# A guest thread's connection from its first call until the thread ends (guest/mesa 0032 and 0033):
# Mesa's connection manager, with fake_transports.h in the place of each transport it includes.
manager="$out/connection-manager"
mkdir -p "$manager/util"
cp "$scratch"/mesa3d/src/gfxstream/guest/connection-manager/GfxStreamConnection{,Manager}.{cpp,h} \
    "$here/fake_transports.h" "$manager/"
for header in GoldfishAddressSpaceStream QemuPipeStream VirtGpu HvSocketStream \
    VirtioGpuAddressSpaceStream VirtioGpuPipeStream util/log; do
    echo '#include "fake_transports.h"' > "$manager/$header.h"
done
"$cxx" -std=c++17 -O2 -Wall -Wextra -pthread "${upstream[@]:2:2}" -I"$manager" -I"$include" \
    "$manager/GfxStreamConnection.cpp" "$manager/GfxStreamConnectionManager.cpp" \
    "$here/connection_manager_test.cpp" -o "$out/connection_manager_test"
"$out/connection_manager_test"
