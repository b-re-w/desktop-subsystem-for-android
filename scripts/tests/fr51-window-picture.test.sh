#!/usr/bin/env bash
# The Linux boot test passes only with a picture of the app's window with a page in it.
set -euo pipefail
cd "$(dirname "$0")/../.."
uv run scripts/tests/window_picture_test.py
