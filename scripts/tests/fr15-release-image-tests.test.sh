#!/usr/bin/env bash
# fr15_a_release_waits_for_the_image_test_of_every_android
#
# Nothing is released that the Image test did not pass on every supported Android release, for the same
# files, and nothing turns that off.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
script="$root/.github/scripts/release/check-image-tests.sh"
workflow="$root/.github/workflows/release-image.yml"
fail() { echo "fr15 image tests: $*" >&2; exit 1; }

# In the job every other one waits for, for each run that publishes, whatever its inputs are.
channel="$(sed -n '/^  channel:$/,/^  guest-programs:$/p' "$workflow")"
step="$(grep -B5 -A1 -F 'run: .github/scripts/release/check-image-tests.sh "$GITHUB_SHA"' <<<"$channel")" \
    || fail "the release does not ask for the Image test"
[[ "$(grep -E '^ *if:' <<<"$step")" == *'if: ${{ !inputs.dev_build }}' ]] || fail "the question depends on more than whether it publishes"
if grep -q 'continue-on-error' <<<"$channel"; then fail "a refusal does not end the run"; fi
if grep -Eq '^      (skip|force|without|ignore)[a-z_]*:' "$workflow"; then fail "the release has an input to go on without the tests"; fi

# The script itself, against runs as GitHub tells of them.
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/repo/.github/scripts/release" "$work/repo/dsa" "$work/repo/docs/locales"
cp "$script" "$root/.github/scripts/release/official-repository.sh" "$work/repo/.github/scripts/release/"
cd "$work/repo"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t
git init -q . && git config core.autocrlf false
printf '{\n  "supported_majors": [16, 17]\n}\n' > dsa/android-versions.json
echo plan > PROJECT.md; echo spec > docs/SPEC.md; echo ko > docs/locales/README_ko.md
git add -A; git commit -qm tested; tested="$(git rev-parse HEAD)"
git rm -q PROJECT.md docs/SPEC.md; git commit -qm "without the documents"; released="$(git rev-parse HEAD)"
echo more > dsa/more; git add -A; git commit -qm changed; changed="$(git rev-parse HEAD)"

# gh: one run, of $RUN_OF, whose jobs are in $work/jobs.
cat > "$work/bin/gh" <<'GH'
#!/usr/bin/env bash
case "$*" in
    *thisisthepy*/actions/*) ;;
    *test-image.yml/runs*) printf '7\t%s\tworkflow_dispatch\n' "$RUN_OF" ;;
    *checks.yml/runs*) ;;
    *runs/7/jobs*) cat "$JOBS" ;;
    *git/trees/*) hash="$(sed -E 's#.*git/trees/([0-9a-f]+).*#\1#' <<<"$*")"
        git ls-tree "$hash" | awk '{ print $2, $3, $4 }' ;;
esac
GH
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH" JOBS="$work/jobs" RUN_OF
jobs_of() {
    local major
    for major in "$@"; do
        for arch in x86_64 arm64; do
            printf 'success\tMake and check the guest image (ubuntu-latest, Android %s, %s)\n' "$major" "$arch"
        done
        printf 'success\tImage test / Boot the image on the kernel process (ubuntu-latest, Android %s, x86_64)\n' "$major"
    done
    printf 'skipped\tBuild the graphics test apps\n'
}
ask() { bash .github/scripts/release/check-image-tests.sh "$1" > "$work/said" 2>&1; }

RUN_OF="$tested"
jobs_of 16 17 > "$JOBS"
ask "$tested" || fail "a commit whose own test passed is refused: $(cat "$work/said")"
ask "$released" || fail "the release branch's commit, which lacks only the documents, is refused: $(cat "$work/said")"
if ask "$changed"; then fail "a commit with other files passes on this one's test"; fi
jobs_of 17 > "$JOBS"
if ask "$tested"; then fail "a test of Android 17 alone is enough"; fi
grep -Fq 'Android 16 was not booted and used' "$work/said" || fail "the refusal does not say what is missing: $(cat "$work/said")"
{ jobs_of 16 17; printf 'failure\tApprove and refuse root for an app on the booted image (ubuntu-latest, Android 16, x86_64)\n'; } > "$JOBS"
if ask "$tested"; then fail "a failed check of Android 16 does not matter"; fi
echo "fr15 image tests: ok"
