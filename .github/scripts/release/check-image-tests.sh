#!/usr/bin/env bash
# Usage: ./.github/scripts/release/check-image-tests.sh <commit>
#
# Fails unless the Image test passed for what <commit> releases, on every Android release DSA supports
# (android-versions.json) and both processors. A release asks it before it builds anything, and nothing
# turns it off: what worked on one release of Android has been missing on another and was published.
#
# The run is one of the Image test, or of Checks, which calls it. Its jobs are what counts, not what
# the run was asked for: an image made and checked for each release and processor, and Android booted on
# each release, with every job of a release's passed. It counts for this commit when it tested the same
# files: the commit itself, or one that differs only in the documents that are taken out of a
# release (sync-release.sh). It is looked for here and in the repository the tests are run in.
#
# Needs gh with GH_TOKEN, and a checkout.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(git rev-parse --show-toplevel)"
commit="$(git rev-parse --verify "$1^{commit}")"
official="$("$here/official-repository.sh")"
repositories=("$official" b-re-w/desktop-subsystem-for-android)
versions="$root/dsa/android-versions.json"
[[ -f "$versions" ]] || versions="$root/subsystems/dsa/android-versions.json"
majors="$(tr -d ' \n' < "$versions" | sed -E 's/.*"supported_majors":\[([0-9,]+)\].*/\1/; s/,/ /g')"
[[ "$majors" =~ ^[0-9]+(\ [0-9]+)+$ ]] || { echo "::error::$versions names no releases of Android" >&2; exit 1; }

# published < "<type> <hash> <path>" lines: a commit's files and folders but for the documents a release
# leaves out. A hash names all that is in a folder, so nothing has to be fetched to compare two.
published() { { grep -vE ' (docs|PROJECT\.md|AGENTS\.md|CLAUDE\.md)$' || true; } | sort; }
subfolders() { sed -n 's/^tree \([0-9a-f]*\) /docs \1 /p' | sort; }
mine="$(git ls-tree "$commit" | awk '{ print $2, $3, $4 }' | published)"
my_docs="$(git ls-tree "$commit:docs" | awk '{ print $2, $3, $4 }' | subfolders)"

# same_files <commit> <repository>: whether it is this one but for those documents.
same_files() {
    [[ "$1" != "$commit" ]] || return 0
    local top docs entries='.tree[] | [.type, .sha, .path] | join(" ")'
    top="$(gh api "repos/$2/git/trees/$1" --jq "$entries" 2> /dev/null | tr -d '\r')" || return 1
    [[ "$(published <<<"$top")" == "$mine" ]] || return 1
    docs="$(awk '$3 == "docs" { print $2 }' <<<"$top")"
    [[ "$(gh api "repos/$2/git/trees/$docs" --jq "$entries" | tr -d '\r' | subfolders)" == "$my_docs" ]]
}

# lacking < "<result>\t<job>" lines: what a run's jobs do not show as passed.
lacking() {
    local jobs major arch of
    jobs="$(cat)"
    for major in $majors; do
        of="$(grep -F "Android $major," <<<"$jobs" || true)"
        for arch in x86_64 arm64; do
            grep -Eq "^success	.*Make and check the guest image \(.*, $arch\)" <<<"$of" \
                || echo "no image of Android $major for $arch was made and checked"
        done
        # develop boots each image in one job; 1.x has a job for each check of a booted one.
        grep -Eq "^success	.*(Boot the image on the kernel process|Approve and refuse root for an app on the booted image) \(ubuntu-latest, Android $major, x86_64\)" <<<"$of" \
            || echo "Android $major was not booted and used"
        grep -v '^success	' <<<"$of" | grep . | sed 's/\t/: /' || true
    done
}

# The newest first; those of this very commit before any other.
reasons=""
for repository in "${repositories[@]}"; do
    runs="$(for workflow in test-image.yml checks.yml; do
        for asked in "head_sha=$commit&per_page=20" "status=completed&per_page=40"; do
            gh api "repos/$repository/actions/workflows/$workflow/runs?$asked" \
                --jq '.workflow_runs[] | [.id, .head_sha, .event] | @tsv' | tr -d '\r'
        done
    done | awk '!seen[$1]++')"
    while IFS=$'\t' read -r run tested event; do
        [[ -n "$run" ]] && same_files "$tested" "$repository" || continue
        missed="$(gh api --paginate "repos/$repository/actions/runs/$run/jobs?per_page=100" \
            --jq '.jobs[] | [.conclusion // .status, .name] | @tsv' | tr -d '\r' | lacking)"
        if [[ -z "$missed" ]]; then
            echo "the Image test passed on Android ${majors// / and } for these files: https://github.com/$repository/actions/runs/$run"
            exit 0
        fi
        reasons+="https://github.com/$repository/actions/runs/$run ($event): $(head -5 <<<"$missed" | paste -sd ';')"$'\n'
    done <<<"$runs"
done
{
    echo "::error::The Image test has not passed for $commit on every supported release of Android (${majors// /, }), so it cannot be released. Run it with android=all: gh workflow run test-image.yml -f android=all"
    printf '%s' "$reasons"
} >&2
exit 1
