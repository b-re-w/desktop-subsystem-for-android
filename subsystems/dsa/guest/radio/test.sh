#!/usr/bin/env bash
# Builds and runs the radio HAL's tests on the build machine: its channel messages against the
# protocol vectors, what crosses between the host's modem and Android and when, and the SIM's files.
#
#   subsystems/dsa/guest/radio/test.sh
#
# Needs a C++17 compiler and the protobuf-lite headers and library of the same version as
# the protoc that generated subsystems/dsa/protocol/cpp/generated (Debian: libprotobuf-dev).
# PROTOBUF_PREFIX points at another installation root (with include/ and lib/). Output goes
# to the ignored build/ folder beside this script.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
protocol="$(cd "$here/../../protocol" && pwd)"
out="$here/build/test"
cxx="${CXX:-c++}"
flags=(-std=c++17 -Wall -Wextra -Werror -I"$here/src")
protobuf=()
if [[ -n "${PROTOBUF_PREFIX:-}" ]]; then
    protobuf+=(-I"$PROTOBUF_PREFIX/include" -L"$PROTOBUF_PREFIX/lib" -Wl,-rpath,"$PROTOBUF_PREFIX/lib")
fi

# The binder services need the NDK to build, so this part is read from their source: "try again"
# would make Android send a message a second time by itself.
if grep -n 'RadioError::SMS_SEND_FAIL_RETRY' "$here"/src/*.cpp; then
    echo "fr62: a message is answered with \"try again\"; Android would send it twice" >&2
    exit 1
fi
# Numbers, texts and what names the SIM are never logged, so a log line takes only what is listed.
if grep -hA3 'RADIO_LOG[EI](' "$here"/src/*_service.cpp "$here/src/radio.cpp" "$here/src/main.cpp" |
    grep -nE 'pdu|number|subscriber|simId|deviceId|networkName|smsc'; then
    echo "fr62: a log line names what is the user's" >&2
    exit 1
fi

rm -rf "$out"
mkdir -p "$out"

# The generated codec is not ours to warn about.
for part in control envelope system android; do
    "$cxx" -std=c++17 -I"$protocol/cpp/generated" "${protobuf[@]}" -c \
        "$protocol/cpp/generated/$part.pb.cc" -o "$out/$part.pb.o"
done
"$cxx" "${flags[@]}" -I"$here/tests" -I"$protocol/cpp/generated" "${protobuf[@]}" \
    "$here/src/cellular_messages.cpp" "$here/src/radio_session.cpp" "$here/src/sim_files.cpp" \
    "$here/tests/radio_test.cpp" "$out"/{control,envelope,system,android}.pb.o \
    -lprotobuf-lite -pthread -o "$out/radio_test"
"$out/radio_test" "$protocol"
