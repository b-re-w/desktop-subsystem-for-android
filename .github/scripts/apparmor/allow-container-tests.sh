#!/usr/bin/env bash
# Lets the tests of the host's container make the container's user namespace on a runner
# whose AppArmor keeps programs without a profile from making one (Ubuntu 23.10 and later).
# It loads the profile DSA's Linux package installs for its service, attached to the
# container's test programs instead, so the tests run under what users' computers have.
# Turning the restriction off instead would test something no user has.
#
#   allow-container-tests.sh <cargo target folder>
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: allow-container-tests.sh <cargo target folder>" >&2
    exit 2
fi
# Without AppArmor nothing restricts user namespaces this way, and there is nothing to load.
if [[ ! -d /sys/kernel/security/apparmor ]]; then
    echo "AppArmor is not running: no profile to load"
    exit 0
fi
root="$(cd "$(dirname "$0")/../../.." && pwd)"
target="$(mkdir -p "$1" && cd "$1" && pwd)"
package_profile="$root/subsystems/dsa/host/platform/linux/packaging/apparmor/dsa-container"
service='/usr/lib/dsa/bin/dsa-linux-hostd'
# Every test program of the container's tests (contain_linux and those it begins the name of)
# and of the package's own, whatever folder and hash
# cargo gives it, and the kernel's process, which the job of the kernel runs in the container.
tests="$target/**/{contain_linux*-*,crash-*,dsx_process-*,dsx-process-kernel}"
profile="$(sed -e "s|^profile dsa-linux-hostd $service |profile dsa-container-tests $tests |" \
    -e 's|<local/dsa-linux-hostd>|<local/dsa-container-tests>|' "$package_profile")"
if ! grep -Fq "profile dsa-container-tests $tests flags=(unconfined)" <<<"$profile"; then
    echo "the package's profile no longer names $service as this script expects:" >&2
    echo "$profile" >&2
    exit 1
fi
printf '%s\n' "$profile" | sudo tee /etc/apparmor.d/dsa-container-tests >/dev/null
sudo apparmor_parser -r -W /etc/apparmor.d/dsa-container-tests
echo "loaded the container's profile for $tests"
