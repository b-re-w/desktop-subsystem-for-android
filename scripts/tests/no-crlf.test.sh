#!/usr/bin/env bash
# Fails if a tracked text file is stored with CRLF line endings.
#
# The repository stores LF. A checkout on Windows may show CRLF in the working files, but a
# commit that stores them breaks every script on Linux ("env: bash\r: No such file or
# directory") and makes the generated protocol code differ from what the generator writes.
# On 2026-12-13 one commit stored 457 files that way, and nothing noticed for a day.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

# What is stored, not what is checked out: `i/crlf` and `i/mixed` are the index's own line
# endings. Binary files are `i/-text` and are left alone.
hits="$(git ls-files --eol | awk '$1 == "i/crlf" || $1 == "i/mixed" { sub(/^[^\t]*\t/, ""); print }')"

if [[ -n "$hits" ]]; then
    echo "error: these files are stored with CRLF line endings; store LF (git add --renormalize)" >&2
    echo "$hits" | head -40 >&2
    echo "$(echo "$hits" | wc -l) files in all" >&2
    exit 1
fi
echo "ok    no file is stored with CRLF line endings"
