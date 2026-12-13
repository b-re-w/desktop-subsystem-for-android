"""Tests for the guest Vulkan driver's export of a fence as a sync file without a sync device.

On the owner's PC (build f68e74a64, Intel Arc, Android 17) Chrome's GPU process logged
'eglCreateSyncKHR failed to create sync object' and 'Failed to create android native fence sync
object' 171 times while it played a video, and its task showed frames of one colour (#000000)
between normal ones. ANGLE makes an EGL native fence by exporting a VkFence as a sync file.
Without a virtio-gpu device or a goldfish sync device (a Hyper-V VM) the pinned gfxstream left
the descriptor at -1 and returned VK_SUCCESS, which ANGLE takes as a failed export. Guest Mesa
patch 0022 waits for the fence on the host and returns a signalled sync file, which a dma-buf
with no fences exports."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
PATCH = next((HERE / "patches/guest/mesa").glob("0022-*.patch"))
TRACKER = "src/gfxstream/guest/vulkan_enc/ResourceTracker.cpp"


def added(name):
    """The added lines of the patch's changes to `name`."""
    text = PATCH.read_text(encoding="utf-8")
    for piece in re.split(r"^diff --git ", text, flags=re.M):
        if piece.startswith(f"a/{name} "):
            return "\n".join(line[1:] for line in piece.splitlines() if line.startswith("+"))
    return ""


class SignalledFenceTests(unittest.TestCase):
    def setUp(self):
        self.code = added(TRACKER)

    def test_pr3_a_fence_is_exported_signalled_only_when_no_device_signals_it(self):
        self.assertIn("bool hostSignals = mFeatureInfo.hasVirtioGpuNativeSync;", self.code)
        self.assertIn("hostSignals = hostSignals || mSyncDeviceFd >= 0;", self.code)
        self.assertIn("if (!hostSignals) {", self.code)

    def test_pr3_a_pending_fence_is_waited_for_on_the_host_before_it_goes_out(self):
        wait = self.code.index("enc->vkWaitForFences(device, 1, &pGetFdInfo->fence, VK_TRUE,")
        export = self.code.index("*pFd = signaledSyncFd();")
        self.assertLess(wait, export)
        self.assertIn("if (currentFenceStatus == VK_NOT_READY) {", self.code)
        # The tracker's lock is not held across the wait on the host.
        lock_scope = self.code[self.code.index("if (!hostSignals) {"):wait]
        self.assertEqual(lock_scope.count("{"), lock_scope.count("}") + 2)

    def test_pr3_no_export_returns_success_without_a_descriptor(self):
        self.assertIn("return *pFd >= 0 ? VK_SUCCESS : VK_ERROR_OUT_OF_HOST_MEMORY;", self.code)

    def test_pr3_the_signalled_sync_file_comes_from_a_dma_buf_with_no_fences(self):
        self.assertIn('open("/dev/dma_heap/system", O_RDONLY | O_CLOEXEC)', self.code)
        self.assertIn("ioctl(heap, DMA_HEAP_IOCTL_ALLOC, &allocation)", self.code)
        self.assertIn("ioctl(buffer, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &exported)", self.code)
        # One buffer per process, made the first time.
        self.assertIn("static const int buffer = [] {", self.code)


if __name__ == "__main__":
    unittest.main()
