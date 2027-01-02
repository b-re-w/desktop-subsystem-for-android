#!/usr/bin/env bash
# Generates the code of every protocol from its definition: the core's, then each system's that has
# messages of its own on the control channel (a folder subsystems/<name>/protocol with a system.proto).
#
#   PROTOC=/path/to/protoc dsx/protocol/generate.sh
#
# Needs protoc 3.21 and cargo. CI runs it and fails when the result is not what is checked in.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo run -q -p dsx-protocol-codegen
for place in ../subsystems/*/protocol/system.proto; do
    [[ -f "$place" ]] || continue
    cargo run -q -p dsx-protocol-codegen -- --system "$(dirname "$place")"
done
