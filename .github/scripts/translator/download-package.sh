#!/usr/bin/env bash
# Downloads the ARM translation package this commit's lock and patches make for an Android
# release, from a passing Translator build run of this repository that has it
# (.github/scripts/ci/download-prebuilt.sh):
#
#   download-package.sh <android16 or android17> <the folder to put it in>
#
# It needs GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail

android="$1"
folder="$2"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
python="$(command -v python3 || command -v python)"
name="arm-translation-$android-$("$python" "$repo_root/subsystems/dsa/guest/arm-translation/digitalis_lock.py" version "$android" | tr -d '\r')"
PREBUILT_PASSED=1 "$repo_root/.github/scripts/ci/download-prebuilt.sh" translator.yml "$name" "$folder"
