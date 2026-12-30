"""Tests for host patch 0068: the renderer's start does not wait for the compositor's pipelines.

On an Intel GPU the driver loads its compiler and checks its signature for the first pipeline that is
made (igc-default64.dll and wintrust.dll came in with gfxstream's start in every log), and the start
waited for it. The first composition comes only once a guest has drawn, so the pipelines are made on a
thread of their own. Who uses them, takes them apart or lets their device go waits for that thread."""

import re
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PATCH = next((ROOT / "patches" / "gfxstream").glob("0068-*.patch"))
RENDERER = ROOT / "dsx/hal/graphics/renderer"


def after(name):
    """What the patch leaves in a file, as far as it shows it."""
    for part in re.split(r"^diff --git ", PATCH.read_text(encoding="utf-8"), flags=re.M):
        if part.startswith(f"a/{name} "):
            return "\n".join(line[1:] for line in part.splitlines()
                             if line[:1] in " +" and not line.startswith("+++"))
    raise AssertionError(f"{PATCH.name} does not change {name}")


class StartPatchTests(unittest.TestCase):
    def test_nfr4_the_pipelines_are_made_beside_the_start(self):
        compositor = after("host/vulkan/CompositorVk.cpp")
        self.assertRegex(compositor, r"m_pipelinesMade = std::async\(std::launch::async")
        self.assertNotIn(".m_graphicsVkPipeline = pipeline", compositor)

    def test_nfr4_whoever_needs_them_or_their_device_waits(self):
        compositor = after("host/vulkan/CompositorVk.cpp")
        self.assertRegex(compositor,
                         r"waitForPipelines\(\);\n\s*compositionVk->pipeline = formatResources")
        self.assertRegex(compositor, r"CompositorVk::~CompositorVk\(\) \{\n.*\n\s*waitForPipelines")
        lost = after("host/vulkan/VkCommonOperations.cpp")
        self.assertLess(lost.index("mCompositorVk->waitForPipelines();"),
                        lost.index("(void)mCompositorVk.release();"))

    def test_nfr4_both_fetch_scripts_apply_it_and_the_log_says_the_steps(self):
        self.assertIn(" 0067 0068;", (RENDERER / "fetch.sh").read_text(encoding="utf-8"))
        self.assertIn('"0068-*.patch"', (RENDERER / "fetch.ps1").read_text(encoding="utf-8"))
        backend = (RENDERER / "dsx_gfx_backend.cpp").read_text(encoding="utf-8")
        self.assertLess(backend.index("startSteps().begin()"),
                        backend.index("int ret = stream_renderer_init("))
        self.assertIn("startSteps().end()", backend)
        self.assertIn("start_steps_test.cpp",
                      (HERE / "tests" / "test.sh").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
