"""Tests for who has something in the renderer, which keeps an idle one from ending under them.

The window manager ended the renderer of a resting Android although apps behind minimized windows
went on: a hardware bitmap's pixels exist only in the renderer, so their pictures came back
empty. The renderer now lists the guest processes that have a device or a ColorBuffer open
(dsx_graphics_holders.h, tested in tests/graphics_holders_test.cpp) and calls the embedder on
each change. Host patch 0061 tells it when a process opens its first ColorBuffer and when it
closes its last one."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PATCH = next((ROOT / "patches" / "gfxstream").glob("0061-*.patch"))
RENDERER = ROOT / "dsx/hal/graphics/renderer"


def read(path):
    return path.read_text(encoding="utf-8")


def added(name):
    for part in re.split(r"^diff --git ", read(PATCH), flags=re.M):
        if part.startswith(f"a/{name} "):
            return "\n".join(l[1:] for l in part.splitlines()
                             if l.startswith("+") and not l.startswith("+++"))
    raise AssertionError(f"{PATCH.name} does not change {name}")


def function(source, start):
    body = source[source.index(start):]
    return body[:body.index("\n}\n")]


class GraphicsHoldersPatchTests(unittest.TestCase):
    def test_nfr5_the_first_open_and_the_last_close_of_a_process_are_told(self):
        frame_buffer = added("host/FrameBuffer.cpp")
        self.assertIn("const bool first = held.empty();\n        held.insert(p_colorbuffer);\n"
                      "        if (first) {\n"
                      "            dsaTellColorBuffersHeldLocked(puid, true);", frame_buffer)
        self.assertIn("if (ite->second.empty()) {\n"
                      "                    dsaTellColorBuffersHeldLocked(puid, false);",
                      frame_buffer)

    def test_nfr5_every_change_of_who_holds_reaches_the_list(self):
        memory = read(RENDERER / "dsx_gfx_memory.cpp")
        for start, change in (
                ("void forget_device(VkDevice device) {", "s_holders.deviceGone(device)"),
                ("void wrap_device_table(VkDevice device, VulkanDispatch* dispatch) {",
                 "s_holders.deviceMade(process, device)"),
                ("void dsx_gfx_memory_process_identified(", "s_holders.identified("),
                ("void dsx_gfx_memory_process_forget(", "s_holders.ended(puid)"),
                ("void dsx_gfx_memory_install(void) {", "s_holders.colorBuffers(puid, holds)")):
            self.assertIn(f"holders_changed({change}", function(memory, start))
        # One call to the embedder, which wakes the thread that follows the device's state.
        self.assertIn("dsx::DeviceStateListener::changed();",
                      function(memory, "void holders_changed(bool changed) {"))

    def test_nfr5_a_process_says_the_user_it_runs_as(self):
        identity = read(next((PATCH.parent / "guest").glob("0003-*.patch")))
        self.assertIn("+    identity.uid = static_cast<uint32_t>(getuid());", identity)
        self.assertIn("dsx_gfx_memory_process_identified(puid, identity.pid, identity.uid, "
                      "identity.name);", read(RENDERER / "dsx_gfx_backend.cpp"))

    def test_pr3_every_context_line_starts_with_a_space(self):
        in_hunk = False
        for line in read(PATCH).splitlines():
            if line.startswith("@@"):
                in_hunk = True
            elif line.startswith("diff --git"):
                in_hunk = False
            elif in_hunk:
                self.assertTrue(line[:1] in (" ", "+", "-"), repr(line))

    def test_pr3_the_fetch_applies_0061_after_0060(self):
        self.assertIn(" 0060 0061", read(RENDERER / "fetch.sh"))
        fetch = read(RENDERER / "fetch.ps1")
        self.assertLess(fetch.index('"0060-*.patch"'), fetch.index('"0061-*.patch"'))
        self.assertIn("graphics_holders_test.cpp", read(HERE / "tests" / "test.sh"))


if __name__ == "__main__":
    unittest.main()
