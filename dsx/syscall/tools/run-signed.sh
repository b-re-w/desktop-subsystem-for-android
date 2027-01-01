#!/bin/sh
# Signs a program for this Mac with the entitlement to use Hypervisor.framework, then runs it
# with the arguments given. Cargo calls it for every program it starts on Apple silicon when
# CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER has its whole path. The signature is ad hoc: it lets the program use the hypervisor on
# this computer and is no signature to ship.
set -eu
program="$1"
shift
codesign --force --sign - --entitlements "$(dirname "$0")/hypervisor.entitlements" "$program" 2>/dev/null
exec "$program" "$@"
