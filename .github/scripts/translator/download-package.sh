#!/usr/bin/env bash
# Downloads the ARM translation package this commit's lock and patches make for an Android
# release, from the newest passing Translator build run on PREBUILT_BRANCH that has it:
#
#   download-package.sh <android16 or android17> <the folder to put it in>
#
# It needs GH_TOKEN, GITHUB_REPOSITORY and PREBUILT_BRANCH.
set -euo pipefail

android="$1"
folder="$2"
python="$(command -v python3 || command -v python)"
name="arm-translation-$android-$("$python" subsystems/dsa/guest/arm-translation/digitalis_lock.py version "$android" | tr -d '\r')"
echo "looking for $name"
for run in $(gh run list --repo "$GITHUB_REPOSITORY" --workflow translator.yml --branch "$PREBUILT_BRANCH" \
               --status success --limit 30 --json databaseId --jq '.[].databaseId'); do
  gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run/artifacts?name=$name" \
    --jq '.artifacts[] | select(.expired | not) | .id' | grep -q . || continue
  echo "ARM translator from: Translator build run $run"
  gh run download "$run" --repo "$GITHUB_REPOSITORY" --name "$name" --dir "$folder"
  ls -l "$folder"
  exit 0
done
echo "::error::No passing Translator build run on $PREBUILT_BRANCH has $name, the translator this commit's lock and patches make. Run the Translator build workflow (translator.yml) on $PREBUILT_BRANCH, then this test."
exit 1
