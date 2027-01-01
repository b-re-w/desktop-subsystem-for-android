#!/usr/bin/env bash
# The core sync carries only the shared paths, keeps the author, adds the trailer, and
# does not send back what came from the peer.
set -euo pipefail
script="$(cd "$(dirname "$0")/../.." && pwd)/.github/scripts/core-sync/core-sync.sh"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cfg=(-c user.name=t -c user.email=t@t)

git init -q -b develop "$work/self"; cd "$work/self"
echo a > AGENTS.md; echo x > other.txt; git add -A; git "${cfg[@]}" commit -q -m base
git clone -q "$work/self" "$work/peer"; git -C "$work/peer" config user.name bot; git -C "$work/peer" config user.email b@b
base="$(git rev-parse HEAD)"
mkdir -p dsx apps/setup apps/settings/common apps/settings/own; echo core > dsx/a.rs; echo y > other.txt
for shared in apps/setup apps/settings/common apps/settings/own; do echo core > $shared/a; done; git add -A
git -c user.name=Author -c user.email=a@a commit -q -m "Change the core"
# A change the peer made, which this repository took with the trailer: it is not sent back.
(cd "$work/peer"; echo b > AGENTS.md; git add -A; git commit -q -m "The peer's own change")
theirs="$(git -C "$work/peer" rev-parse HEAD)"
echo b > AGENTS.md; git add -A; git "${cfg[@]}" commit -q -m "Echo" -m "Core-Sync-From: dsx@$theirs"

branch="$("$script" "$base" HEAD "$work/peer" dsa)"
[[ "$branch" == core-sync/from-dsa ]] || { echo "fail: no branch"; exit 1; }
cd "$work/peer"
[[ "$(cat dsx/a.rs)" == core ]] || { echo "fail: core not carried"; exit 1; }
[[ "$(cat apps/setup/a apps/settings/common/a | tr -d '\r\n')" == corecore ]] || { echo "fail: the apps' shared parts were not carried"; exit 1; }
[[ "$(cat other.txt)" == x && ! -e apps/settings/own ]] || { echo "fail: a path outside the core was carried"; exit 1; }
[[ "$(git rev-list --count develop..core-sync/from-dsa)" == 1 ]] || { echo "fail: a synced commit echoed back"; exit 1; }
[[ "$(git log -1 --format=%an)" == Author ]] || { echo "fail: author lost"; exit 1; }
git log -1 --format=%B | grep -q "^Core-Sync-From: dsa@" || { echo "fail: no trailer"; exit 1; }

# A later run whose range holds carried commits again takes only what is new. Here two
# commits were carried, the second changing the first one's lines, and the range starts at
# the base once more, as it does when a branch merged its base: replayed, the first commit
# would no longer apply.
git switch -q develop; git merge -q --ff-only core-sync/from-dsa
cd "$work/self"
first="$(git rev-parse HEAD)"
echo newer > dsx/a.rs; git add -A; git "${cfg[@]}" commit -q -m "Change the core again"
"$script" "$first" HEAD "$work/peer" dsa >/dev/null
git -C "$work/peer" switch -q develop; git -C "$work/peer" merge -q --ff-only core-sync/from-dsa
echo more > dsx/b.rs; git add -A; git "${cfg[@]}" commit -q -m "Add to the core"
branch="$("$script" "$base" HEAD "$work/peer" dsa 2>/dev/null)" || { echo "fail: a carried commit was replayed"; exit 1; }
cd "$work/peer"
[[ "$(cat dsx/b.rs)" == more && "$(cat dsx/a.rs)" == newer ]] || { echo "fail: the new commit was not carried"; exit 1; }
[[ "$(git rev-list --count develop..core-sync/from-dsa)" == 1 ]] || { echo "fail: more than the new commit was carried"; exit 1; }

# A commit that leaves nothing to change here leaves no commit behind, and what comes after
# it is still carried. A patch loses its carriage returns on the way, so a commit that only
# turns CRLF into LF is such a commit (commit 667010f68 stored CRLF, and its repair came
# through the sync).
git switch -q develop; git merge -q --ff-only core-sync/from-dsa
cd "$work/self"
last="$(git rev-parse HEAD)"
printf 'one\r\ntwo\r\n' > dsx/c.rs; git -c core.autocrlf=false add -A; git "${cfg[@]}" commit -q -m "Store CRLF"
# The peer gets the file without its carriage returns, so the two cores differ, and the
# sync says so (status 3).
status=0
"$script" "$last" HEAD "$work/peer" dsa >/dev/null 2>&1 || status=$?
[[ "$status" == 3 ]] || { echo "fail: a file that arrived with other bytes went unnoticed (status $status)"; exit 1; }
git -C "$work/peer" switch -q develop; git -C "$work/peer" merge -q --ff-only core-sync/from-dsa
last="$(git rev-parse HEAD)"
printf 'one\ntwo\n' > dsx/c.rs; git -c core.autocrlf=false add -A; git "${cfg[@]}" commit -q -m "Store LF again"
echo after > dsx/d.rs; git add -A; git "${cfg[@]}" commit -q -m "And one after it"
branch="$("$script" "$last" HEAD "$work/peer" dsa 2>/dev/null)" || { echo "fail: a commit with nothing left to change stopped the sync"; exit 1; }
cd "$work/peer"
[[ "$(cat dsx/d.rs)" == after ]] || { echo "fail: the commit after it was not carried"; exit 1; }
[[ "$(git rev-list --count develop..core-sync/from-dsa)" == 1 ]] || { echo "fail: an empty commit was left"; exit 1; }

# Commits that do not apply one by one still arrive, as one commit. Here a branch changed a
# line that the base changed too, and settled it in a merge commit, which is not replayed:
# the branch's own commit no longer applies. The whole change of the range is carried as one
# commit that names every commit it stands for, so none of them is carried or sent again.
git switch -q develop; git merge -q --ff-only core-sync/from-dsa
cd "$work/self"
last="$(git rev-parse HEAD)"
printf 'one\ntwo\nthree\n' > dsx/e.rs; git add -A; git "${cfg[@]}" commit -q -m "Start a file"
"$script" "$last" HEAD "$work/peer" dsa >/dev/null 2>&1
git -C "$work/peer" switch -q develop; git -C "$work/peer" merge -q --ff-only core-sync/from-dsa
last="$(git rev-parse HEAD)"
git switch -q -c topic
printf 'one\ntwo by topic\nthree\n' > dsx/e.rs; git add -A
git -c user.name=Author -c user.email=a@a commit -q -m "Change it on a branch"
topic="$(git rev-parse HEAD)"
git switch -q develop
printf 'one\ntwo by base\nthree\n' > dsx/e.rs; git add -A; git "${cfg[@]}" commit -q -m "Change it on the base"
on_base="$(git rev-parse HEAD)"
"$script" "$last" HEAD "$work/peer" dsa >/dev/null 2>&1
git -C "$work/peer" switch -q develop; git -C "$work/peer" merge -q --ff-only core-sync/from-dsa
git "${cfg[@]}" merge -q topic >/dev/null 2>&1 || true
printf 'one\ntwo by both\nthree\n' > dsx/e.rs; git add -A; git "${cfg[@]}" commit -q -m "Merge topic"
branch="$("$script" "$on_base" HEAD "$work/peer" dsa 2>/dev/null)" || { echo "fail: commits settled in a merge were not carried as one"; exit 1; }
[[ "$branch" == core-sync/from-dsa ]] || { echo "fail: no branch for the commit that stands for the range"; exit 1; }
cd "$work/peer"
[[ "$(sed -n 2p dsx/e.rs)" == "two by both" ]] || { echo "fail: the range's change did not arrive"; exit 1; }
[[ "$(git rev-list --count develop..core-sync/from-dsa)" == 1 ]] || { echo "fail: the range is not one commit"; exit 1; }
git log -1 --format=%B | grep -q "^Core-Sync-From: dsa@$topic$" || { echo "fail: the commit it stands for is not named"; exit 1; }
git log -1 --format=%B | grep -q "Change it on a branch (Author)" || { echo "fail: the commit's subject and author are not listed"; exit 1; }
git switch -q develop; git merge -q --ff-only core-sync/from-dsa
cd "$work/self"
[[ -z "$("$script" "$on_base" HEAD "$work/peer" dsa 2>/dev/null)" ]] || { echo "fail: a commit carried in one was carried again"; exit 1; }

# A change that only a merge commit made is in no commit the replay sees: a branch changed
# the core at an old path, and the merge moved it under dsx/. The sync says so and fails
# instead of ending as if the two cores were the same.
cd "$work/self"
last="$(git rev-parse HEAD)"
git switch -q -c old-path
mkdir -p old; echo moved > old/m.rs; git add -A; git "${cfg[@]}" commit -q -m "Add a file at the old path"
git switch -q develop
git "${cfg[@]}" merge -q --no-ff --no-commit old-path >/dev/null 2>&1 || true
git mv old/m.rs dsx/m.rs; git "${cfg[@]}" commit -q -m "Merge old-path"
status=0
"$script" "$last" HEAD "$work/peer" dsa >/dev/null 2>"$work/err" || status=$?
[[ "$status" == 3 ]] || { echo "fail: a change only a merge commit made went unnoticed (status $status)"; exit 1; }
grep -q "dsx/m.rs" "$work/err" || { echo "fail: the file that differs is not named"; exit 1; }
# While the peer has a core change of its own still to send, the cores differ for that
# reason, and the check stays quiet.
(cd "$work/peer"; git switch -q develop; echo own > dsx/own.rs; git add -A; git commit -q -m "The peer's next change")
"$script" "$last" HEAD "$work/peer" dsa >/dev/null 2>&1 || { echo "fail: the peer's own pending change was reported as a miss"; exit 1; }
echo "ok    core sync carries the core, keeps the author and does not echo"
