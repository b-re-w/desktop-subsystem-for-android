#!/usr/bin/env bash
# Checks that a Linux package cannot be made without what Android runs with: the kernel's
# program, the program of Android's processes and the kernel, in the package's own list of files
# and named by its configuration. Stand-in programs are packaged by the real script. The .rpm and
# the real programs are checked by the same script in .github/actions/linux-packages, for the
# package test and every release.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
build="$root/subsystems/dsa/host/platform/linux/packaging/build-packages.sh"
check="$root/.github/scripts/release/check-linux-package-kernel.sh"
action="$root/.github/actions/linux-packages/action.yml"

fail() {
    echo "fr48 Linux package's kernel: $*" >&2
    exit 1
}

# Every package, tested or released, is built by this action, which checks what it built.
grep -Fq 'check-linux-package-kernel.sh --arch "$ARCH" "$OUT"/*.deb "$OUT"/*.rpm' "$action" \
    || fail "the built packages are not checked"

if [[ "$(uname -s)" != Linux ]]; then
    echo "fr48 Linux package's kernel: a package is built on Linux only"
    exit 0
fi

case "$(uname -m)" in
    x86_64) arch=amd64; own='\x3e'; other='\xb7' ;;
    aarch64) arch=arm64; own='\xb7'; other='\x3e' ;;
    *) fail "no package is made for $(uname -m)" ;;
esac

scratch="$(mktemp -d "${TMPDIR:-/tmp}/fr48-package.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

# The header of a program for processor $1 that names no loader.
static_program() {
    printf '\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00'
    printf "$1"'\x00\x01\x00\x00\x00'
    head -c 28 /dev/zero
    printf '\x40\x00\x38\x00\x00\x00\x40\x00\x00\x00\x00\x00'
}

bin="$scratch/bin"
vm="$scratch/vm"
geodata="$scratch/geodata"
mkdir "$bin" "$vm" "$geodata"
# A program that loads the computer's libraries, as the others are.
loading="$(readlink -f "$(type -P true)")"
restore() {
    install -m 0755 "$loading" "$bin/dsa"
    install -m 0755 "$loading" "$bin/dsa-kernel"
    static_program "$own" > "$bin/dsa-process"
    chmod 0755 "$bin/dsa-process"
    static_program "$own" > "$scratch/vmlinux"
}
for file in crosvm passt passt-source.tar.gz crosvm-crates.txt; do echo stand-in > "$vm/$file"; done
for file in address-boundaries.bin NOTICE.txt; do echo stand-in > "$geodata/$file"; done

package() {
    rm -rf "$scratch/out"
    "$build" --bin-dir "$bin" --version 1.3.0 --out "$scratch/out" --arch "$arch" --no-rpm --no-repo \
        --hosted-kernel "$scratch/vmlinux" --placeholder-kernel --vm-programs "$vm" \
        --geodata-dir "$geodata" --image-list-url https://example.invalid/images.json \
        --trusted-key "$(printf '0%.0s' {1..64})" > "$scratch/log" 2>&1
}
deb="$scratch/out/desktop-subsystem-for-android_1.3.0_$arch.deb"

# fr48_the_package_carries_the_programs_and_the_kernel_its_configuration_names
restore
package || fail "the package was not made: $(cat "$scratch/log")"
dpkg-deb --contents "$deb" | awk '{ print $6 }' > "$scratch/contents"
for path in bin/dsa-kernel bin/dsa-process kernel/vmlinux installed-package.json; do
    grep -Fxq "./usr/lib/dsa/$path" "$scratch/contents" || fail "the package has no $path"
done
"$check" --arch "$arch" "$deb" >/dev/null || fail "a complete package was refused"
# An upgrade keeps an edited configuration and replaces the record.
dpkg-deb --ctrl-tarfile "$deb" | tar -xO ./conffiles > "$scratch/conffiles"
grep -Fxq /etc/dsa/dsa-hostd.json "$scratch/conffiles" || fail "an upgrade replaces the user's configuration"
if grep -Fq installed-package.json "$scratch/conffiles"; then
    fail "an upgrade would keep an older package's record"
fi

# fr48_no_package_is_made_without_one_of_them
for missing in "$bin/dsa-kernel" "$bin/dsa-process" "$scratch/vmlinux"; do
    restore
    rm "$missing"
    if package; then fail "a package was made without $(basename "$missing")"; fi
    grep -Fq "$(basename "$missing")" "$scratch/log" || fail "what is missing is not named: $(cat "$scratch/log")"
done

# fr48_a_package_with_the_wrong_files_is_refused
refused() {
    package || fail "the package was not made: $(cat "$scratch/log")"
    if "$check" --arch "$arch" "$deb" > "$scratch/log" 2>&1; then fail "$1 was accepted"; fi
    grep -Fq "$2" "$scratch/log" || fail "the refusal of $1 says something else: $(cat "$scratch/log")"
}
restore
static_program "$other" > "$scratch/vmlinux"
refused "the kernel of another processor" "vmlinux of $(basename "$deb") is not for $arch"
restore
install -m 0755 "$loading" "$bin/dsa-process"
refused "a dsa-process that loads libraries" "loads the computer's libraries"

echo "fr48 Linux package's kernel: ok"
