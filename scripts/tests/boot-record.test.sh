#!/usr/bin/env bash
# The record of Android's start: what Android writes of it, and the tool that lays it out.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

uv run scripts/tests/boot_record_test.py
