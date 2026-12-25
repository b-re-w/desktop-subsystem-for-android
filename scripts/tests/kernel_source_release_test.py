# /// script
# requires-python = ">=3.11"
# ///
"""Tests for scripts/tests/kernel_source_release.py."""

import importlib.util
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("kernel_source_release", HERE / "kernel_source_release.py")
ksr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ksr)

GOOD = """\
name: Release
jobs:
  hosted-kernel:
    steps:
      - name: Build
        uses: ./.github/actions/hosted-kernel
      - uses: actions/upload-artifact@v4
        with:
          name: hosted-kernel-${{ matrix.name }}
          path: |
            out/vmlinux
            out/${{ matrix.source }}
  image:
    steps:
      - name: Publish the image
        run: gh release create "$tag" "${files[@]}"
  list:
    steps:
      - name: Publish the list
        run: gh release upload images hosted-images.json
"""


class Workflow(unittest.TestCase):
    def test_nfr7_release_with_kernel_and_source_passes(self):
        self.assertEqual(ksr.problems(GOOD), [])

    def test_nfr7_kernel_artifact_without_source_fails(self):
        bad = GOOD.replace("            out/${{ matrix.source }}\n", "", 1)
        self.assertEqual(ksr.problems(bad), ["job hosted-kernel: uploads the kernel without its source"])

    def test_nfr7_a_kernel_for_the_images_is_not_built_again(self):
        bad = GOOD.replace("name: hosted-kernel-${{ matrix.name }}", "name: guest-kernel")
        self.assertEqual(ksr.problems(bad),
                         ["job hosted-kernel: names guest-kernel, the kernel no image holds any more"])

    HOSTED_INSTALLERS = """  installer-x64:
    steps:
      - name: Build the package
        uses: ./.github/actions/windows-installer
      - name: Publish the installer
        run: |
          $hostedSource = 'out/hosted-kernel-source.tar.gz'
          gh release create "v$version" setup.exe $hostedSource
  installer-arm64:
    steps:
      - name: Take the arm64 kernel
        uses: actions/download-artifact@v4
        with:
          name: hosted-kernel-arm64
      - name: Add the ARM64 installer to the release
        run: |
          gh release upload "v$version" setup-arm64.exe SHA256SUMS.txt --clobber
          bash publish-kernel-source.sh --hosted --version $version --arch arm64 out/hosted-kernel-source-arm64.tar.gz
"""

    def test_fr48_the_installers_publish_the_source_of_the_kernel_they_carry(self):
        self.assertEqual(ksr.problems(GOOD + self.HOSTED_INSTALLERS), [])

    def test_fr48_an_installer_without_its_kernels_source_fails(self):
        bad = self.HOSTED_INSTALLERS.replace("          $hostedSource = 'out/hosted-kernel-source.tar.gz'\n", "").replace(
            " out/hosted-kernel-source-arm64.tar.gz", " out/other.tar.gz")
        self.assertEqual(ksr.problems(GOOD + bad), [
            "job installer-x64: publishes v<version> with hosted-kernel-x86_64 but not hosted-kernel-source.tar.gz",
            "job installer-arm64: publishes v<version> with hosted-kernel-arm64 but not "
            "hosted-kernel-source-arm64.tar.gz",
        ])

    def test_nfr7_the_real_release_workflow_ships_the_kernel_source(self):
        self.assertEqual(ksr.problems(ksr.DEFAULT.read_text(encoding="utf-8")), [])


if __name__ == "__main__":
    unittest.main()
