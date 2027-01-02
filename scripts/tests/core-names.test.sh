#!/usr/bin/env bash
# The shared core (dsx/) names no guest system, and its control channel has no message that only one
# system uses. Both repositories have this same test.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

python3 scripts/tests/core_names_test.py
python3 scripts/tests/core_names.py
