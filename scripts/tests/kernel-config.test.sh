#!/usr/bin/env bash
# Checks what Android adds to the core's kernel (subsystems/dsa/kernel/hosted.config) against what it needs.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

python3 subsystems/dsa/kernel/test_android_config.py
