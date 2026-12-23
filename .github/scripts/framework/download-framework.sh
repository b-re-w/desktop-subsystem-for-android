#!/usr/bin/env bash
# Downloads the patched framework for one image into a folder (make-image.py --framework).
#
#   download-framework.sh <android major> <x86_64 or arm64> <out folder>
#
# FRAMEWORK_BRANCH names the branch whose Framework build runs are searched; without it that is
# develop, then preview, as for DocumentsUI (.github/scripts/apps/download-documentsui.sh). The
# artifact is framework-android<major>-<arch>-<lock version>, from the newest run there that has
# one unexpired, whether or not the run's other jobs passed: the version names the lock and the
# patches, so a build of other patches never matches. Needs GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail

major="$1"
arch="$2"
out="$3"
branches="${FRAMEWORK_BRANCH:-develop preview}"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
android="android$major"
version="$(python3 "$repo_root/subsystems/dsa/guest/framework/framework_lock.py" version "$android")"
name="framework-$android-$arch-$version"
echo "looking for $name"
for run in $(for branch in $branches; do
               gh run list --repo "$GITHUB_REPOSITORY" --workflow framework.yml --branch "$branch" \
                 --limit 30 --json databaseId --jq '.[].databaseId'
             done); do
  gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run/artifacts?name=$name" \
    --jq '.artifacts[] | select(.expired | not) | .id' | grep -q . || continue
  echo "run $run has it"
  mkdir -p "$out"
  gh run download "$run" --repo "$GITHUB_REPOSITORY" --name "$name" --dir "$out"
  cat "$out/framework.json"
  exit 0
done
echo "::error::No Framework build run on ${branches/ / or } has $name, so the image would have the published framework, in which the mouse does not land where the host's pointer is. Run the Framework build workflow on ${branches%% *} with android set to $android and arch to $arch."
exit 1
