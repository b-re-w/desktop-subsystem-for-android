#!/usr/bin/env bash
# Runs a program as DSA's installed service runs: as root, with the privileges its unit names and
# no other, and with no way to gain one. The CI's cargo runs its tests through it.
#
#   as-service.sh <program> [arguments]
set -euo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd)
unit=$root/subsystems/dsa/host/platform/linux/packaging/systemd/dsa-hostd.service
privileges=$(sed -n 's/^CapabilityBoundingSet=//p' "$unit")
if [ -z "$privileges" ]; then
  echo "the service's unit names no privileges (CapabilityBoundingSet)" >&2
  exit 1
fi
kept=$(tr 'A-Z ' 'a-z,' <<< "$privileges" | sed 's/cap_/+/g')
exec sudo setpriv --no-new-privs --inh-caps=-all --bounding-set="-all,$kept" "$@"
