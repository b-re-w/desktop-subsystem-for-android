#!/usr/bin/env bash
# owner-parts.sh <what a kernel said>: the host's table of who has each page of the kernel's
# memory holds memory for the pages of processes alone. When the kernel says how much is there, no
# program has run, so a table that grows with the memory shows here whatever the memory is.
set -eu
line=$(grep -a -m 1 -o "hosted_own: [0-9]* of [0-9]* parts" "$1" || true)
if [ -z "$line" ]; then
  echo "the kernel did not say how much of the table of who has a page is there" >&2
  exit 1
fi
read -r _ there _ all _ <<< "$line"
echo "$there of $all parts of the table of who has a page are there"
if [ "$all" -lt 32 ] || [ "$there" -gt 4 ]; then
  echo "the table takes memory for pages that no process has" >&2
  exit 1
fi
