#!/usr/bin/env bash
# Replays the commits of one repository that changed the shared core onto another. The shared core is
# what paths.txt beside this names: dsx/, AGENTS.md and the apps' parts that the subsystems share.
#
# DSA (desktop-subsystem-for-android) and DSX (desktop-subsystem-for-everything) both
# carry these paths and keep them identical. Run inside a clone of the repository the
# changes come from: it takes the commits in BEFORE..AFTER that touched those paths and
# replays them, limited to those paths, on a new branch of DEST_DIR. Commits that came from
# DEST in the first place carry a Core-Sync-From trailer and are skipped, so a change never
# echoes back. A commit DEST already carries (its trailer names it) is skipped too, and a
# commit whose change DEST already has is dropped as empty.
#
# Usage: core-sync.sh BEFORE AFTER DEST_DIR FROM_NAME
#   DEST_DIR   the repository the commits go to, with its base branch checked out
#   FROM_NAME  dsa or dsx, the repository the commits come from, written into the trailer
# It prints the branch it made, or nothing when there is nothing to carry. When a commit
# does not apply by itself (a merge commit settled it, and merge commits are not replayed),
# the change of the whole range is carried as one commit instead, which lists the commits it
# stands for and carries a trailer for each. When that does not apply either, nothing is
# carried, the commits are listed on stderr, and the exit status is 2.
#
# Last, it checks the result: once DEST has everything, its core must be the same as the one
# at AFTER. A change that only a merge commit made (a branch that changed the core at an old
# path, moved by the merge) is in no commit the replay sees. When the two cores differ and
# DEST has no core commit of its own still to send, the files that differ are listed on
# stderr and the exit status is 3, after the branch is printed.
set -euo pipefail

before="$1" after="$2" peer="$3" self="$4"  # peer: DEST_DIR, self: FROM_NAME
mapfile -t paths < <(sed 's/\r$//; /^#/d; /^$/d' "$(dirname "${BASH_SOURCE[0]}")/paths.txt")
(( ${#paths[@]} )) || { echo "core-sync.sh: paths.txt names nothing" >&2; exit 1; }

if [[ -z "$before" || "$before" =~ ^0+$ ]] || ! git cat-file -e "$before^{commit}" 2>/dev/null; then
  before="$(git rev-parse "$after^")"
fi

# What DEST already carries, by its trailers. A range can hold such commits again: a branch
# that merged its base brings the base's commits into the range of its own first commit.
carried="$(git -C "$peer" log --format=%B | sed -n "s/^Core-Sync-From: ${self}@\\([0-9a-f]\\{40\\}\\)$/\\1/p")"

# Fails with status 3 when DEST's core, as the branch leaves it, is not the core at AFTER,
# unless DEST has core commits of its own that this repository has not taken yet.
same_core() {
  local other mine theirs c
  [[ "$self" == dsa ]] && other=dsx || other=dsa
  mine="$(git log --format=%B "$after" | sed -n "s/^Core-Sync-From: ${other}@\\([0-9a-f]\\{40\\}\\)$/\\1/p")"
  while read -r c; do
    [[ -z "$c" ]] && continue
    git cat-file -e "$c^{commit}" 2>/dev/null && continue
    git -C "$peer" log -1 --format=%B "$c" | grep -q '^Core-Sync-From: ' && continue
    grep -qx "$c" <<<"$mine" && continue
    return 0
  done < <(git -C "$peer" log --no-merges --format=%H -- "${paths[@]}")
  mine="$(git ls-tree -r "$after" -- "${paths[@]}")"
  theirs="$(git -C "$peer" ls-tree -r HEAD -- "${paths[@]}")"
  [[ "$mine" == "$theirs" ]] && return 0
  {
    echo "the two cores differ after the sync; a merge commit changed these, carry them by hand:"
    diff <(echo "$mine") <(echo "$theirs") | sed -n 's/^[<>] .*\t/  /p' | sort -u || true
  } >&2
  return 3
}

commits=()
while read -r c; do
  [[ -z "$c" ]] && continue
  if git log -1 --format=%B "$c" | grep -q '^Core-Sync-From: '; then continue; fi
  if grep -qx "$c" <<<"$carried"; then continue; fi
  commits+=("$c")
done < <(git log --reverse --no-merges --format=%H "$before..$after" -- "${paths[@]}")

(( ${#commits[@]} )) || { same_core; exit; }

branch="core-sync/from-$self"
git -C "$peer" switch -q -C "$branch"
start="$(git -C "$peer" rev-parse HEAD)"
failed=()
for c in "${commits[@]}"; do
  if (( ${#failed[@]} )); then failed+=("$c"); continue; fi
  head="$(git -C "$peer" rev-parse HEAD)"
  if git format-patch -1 --stdout "$c" -- "${paths[@]}" | git -C "$peer" am -3 --empty=drop -q >&2; then
    if [[ "$(git -C "$peer" rev-parse 'HEAD^{tree}')" == "$(git -C "$peer" rev-parse "$head^{tree}")" ]]; then
      # DEST already has the change (a three-way merge found nothing left of it): no commit.
      git -C "$peer" reset -q --hard "$head"
    else
      git -C "$peer" commit -q --amend --no-edit --trailer "Core-Sync-From: $self@$c"
    fi
  else
    git -C "$peer" am --abort
    failed+=("$c")
  fi
done

if (( ${#failed[@]} )); then
  # Commits that a merge commit settled do not apply one by one, and merge commits are not
  # replayed. The change of the whole range does apply, so it goes as one commit that names
  # every commit it stands for.
  git -C "$peer" reset -q --hard "$start"
  if git diff --binary "$before" "$after" -- "${paths[@]}" \
      | git -C "$peer" apply --3way --index --whitespace=nowarn >&2; then
    if git -C "$peer" diff --cached --quiet; then
      same_core; exit
    fi
    {
      echo "Chore: Carry ${#commits[@]} core commits from ${self^^} as one"
      echo
      echo "They did not apply one by one: a merge commit settled them, and merge commits"
      echo "are not replayed. This is the change of the whole range."
      echo
      for c in "${commits[@]}"; do
        git log -1 --format='- %h %s (%an)' "$c"
      done
      echo
      # The newest first: the next run starts after the first trailer it reads.
      for (( i = ${#commits[@]} - 1; i >= 0; i-- )); do
        echo "Core-Sync-From: $self@${commits[i]}"
      done
    } | git -C "$peer" commit -q -F -
    echo "$branch"
    same_core; exit
  fi
  git -C "$peer" reset -q --hard "$start"
  printf 'did not apply on the peer, resolve by hand: %s\n' "${failed[@]}" >&2
  exit 2
fi
if [[ "$(git -C "$peer" rev-parse HEAD)" != "$start" ]]; then
  echo "$branch"
fi
same_core
