#!/usr/bin/env bash
# Makes the SPIR-V the WebGPU test's guest uses from its GLSL, with the glslang on the PATH.
# The compiled shaders are not checked in.
set -euo pipefail
shaders="$(cd "$(dirname "$0")/../../.." && pwd)/dsx/hal/graphics/webgpu/tests/shaders"
for source in "$shaders"/*.vert "$shaders"/*.frag "$shaders"/*.comp; do
  glslangValidator -V --target-env vulkan1.1 -o "$source.spv" "$source"
done
