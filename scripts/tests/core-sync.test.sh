#!/usr/bin/env bash
# The core sync carries only dsx/ and AGENTS.md, keeps the author, adds the trailer, and
# does not send back what came from the peer.
set -euo pipefail
script="$(cd "$(dirname "$0")/../.." && pwd)/.github/scripts/core-sync/core-sync.sh"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cfg=(-c user.name=t -c user.email=t@t)

git init -q -b develop "$work/self"; cd "$work/self"
echo a > AGENTS.md; echo x > other.txt; git add -A; git "${cfg[@]}" commit -q -m base
git clone -q "$work/self" "$work/peer"; git -C "$work/peer" config user.name bot; git -C "$work/peer" config user.email b@b
base="$(git rev-parse HEAD)"
mkdir dsx; echo core > dsx/a.rs; echo y > other.txt; git add -A
git -c user.name=Author -c user.email=a@a commit -q -m "Change the core"
echo b > AGENTS.md; git add -A; git "${cfg[@]}" commit -q -m "Echo" -m "Core-Sync-From: dsx@1234"

branch="$("$script" "$base" HEAD "$work/peer" dsa)"
[[ "$branch" == core-sync/from-dsa ]] || { echo "fail: no branch"; exit 1; }
cd "$work/peer"
[[ "$(cat dsx/a.rs)" == core ]] || { echo "fail: core not carried"; exit 1; }
[[ "$(cat other.txt)" == x ]] || { echo "fail: a path outside the core was carried"; exit 1; }
[[ "$(cat AGENTS.md)" == a ]] || { echo "fail: a synced commit echoed back"; exit 1; }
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
echo "ok    core sync carries the core, keeps the author and does not echo"
