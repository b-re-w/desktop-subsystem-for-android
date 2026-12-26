#!/usr/bin/env bash
# Checks that built Linux packages carry every program an installed DSA starts and what Android runs
# with, by the files in each package and not by the folder they were made from:
#
#   check-linux-package-kernel.sh --arch amd64|arm64 <package.deb|package.rpm>...
#
#   - every program of DSA's (packaging/programs), and each one a unit or a desktop file starts
#   - dsa-kernel, which runs Android's kernel as a program of the computer, and dsa-process beside
#     it, the program of each of Android's processes, both executable and for the processor
#   - dsa-process loads no library: Android's processes have none of the computer's
#   - the C library inside dsa-process is glibc 2.36 or newer: the program moves itself into the
#     few addresses an Android process leaves it, where the kernel cannot extend its data (brk).
#     An older glibc takes the first thread's memory there without looking whether it got any, and
#     the program ends with SIGSEGV; since 2.36 it takes it with mmap
#   - the kernel, for the processor
#   - the service's configuration and the package's own record, which name exactly those files
#   - no program links a library that is not in what the package asks for
#
# A package that lacks one of them installs, and then starts no Android or not all of DSA.
set -euo pipefail

programs="$(dirname "$0")/../../../subsystems/dsa/host/platform/linux/packaging/programs"

die() {
    echo "check-linux-package-kernel: $*" >&2
    exit 1
}

arch=""
if [[ "${1:-}" == --arch ]]; then
    arch="${2:-}"
    shift 2
fi
case "$arch" in
    amd64) machine="X86-64" ;;
    arm64) machine="AArch64" ;;
    *) die "name the packages' processor with --arch amd64 or --arch arm64" ;;
esac
[[ $# -gt 0 ]] || die "name the packages to check"

scratch="$(mktemp -d "${TMPDIR:-/tmp}/dsa-package.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

number=0
for package in "$@"; do
    [[ -f "$package" ]] || die "there is no $package"
    name="$(basename "$package")"
    number=$((number + 1))
    files="$scratch/$number"
    mkdir "$files"
    # Only DSA's own folders and what starts its programs: the Android image in the package is
    # gigabytes.
    case "$package" in
        *.deb) dpkg-deb --fsys-tarfile "$package" | tar -x -C "$files" ./usr/bin \
            ./usr/lib/dsa ./usr/lib/systemd ./usr/share/applications ./etc/dsa ;;
        *.rpm) rpm2cpio "$package" | (cd "$files" && cpio -idm --quiet './usr/bin/*' \
            './usr/lib/dsa/*' './usr/lib/systemd/*' './usr/share/applications/*' './etc/dsa/*') ;;
        *) die "$name is neither a .deb nor an .rpm" ;;
    esac

    while read -r started; do
        [[ -x "$files/usr/lib/dsa/bin/$started" ]] \
            || die "$name has no $started, which an installed DSA starts"
    done < "$programs"
    # /usr/bin/dsa is a link to the program in DSA's own folder.
    while read -r started; do
        [[ "$started" == /* ]] || started="/usr/lib/dsa/bin/$started"
        [[ -x "$files$started" ]] || die "$name starts $started, which it does not have"
    done < <(sed -nE 's/^(ExecStart|Exec)=([^ ]+).*/\2/p' "$files"/usr/lib/systemd/*/*.service \
        "$files"/usr/share/applications/*.desktop)

    program=/usr/lib/dsa/bin/dsa-kernel
    process=/usr/lib/dsa/bin/dsa-process
    kernel=/usr/lib/dsa/kernel/vmlinux
    for path in "$program" "$process" "$kernel"; do
        [[ -s "$files$path" ]] || die "$name has no $path"
        LC_ALL=C readelf -h "$files$path" 2>/dev/null | grep 'Machine:' | grep -Fq "$machine" \
            || die "$path of $name is not for $arch"
    done
    for path in "$program" "$process"; do
        [[ -x "$files$path" ]] || die "$path of $name is not executable"
    done
    if LC_ALL=C readelf -lW "$files$process" | grep -q INTERP; then
        die "$process of $name loads the computer's libraries; it is built with -C target-feature=+crt-static"
    fi
    library="$(LC_ALL=C grep -aoE 'GNU C Library [^,]* version [0-9]+\.[0-9]+' "$files$process" \
        | head -n 1 | grep -oE '[0-9]+\.[0-9]+$' || true)"
    [[ -n "$library" && "$(printf '%s\n' 2.36 "$library" | sort -V | head -n 1)" == 2.36 ]] \
        || die "$process of $name has the C library ${library:-of no known version} inside it, and starts only with glibc 2.36 or newer"
    for path in /etc/dsa/dsa-hostd.json /usr/lib/dsa/installed-package.json; do
        [[ -f "$files$path" ]] || die "$name has no $path"
        jq -e --arg program "$program" --arg kernel "$kernel" \
            '.kernel_process == { program: $program, kernel: $kernel }' "$files$path" >/dev/null \
            || die "$path of $name does not name $program and $kernel"
    done
    # The settings app's libraries come with GTK's own packages.
    for linked in "$files"/usr/lib/dsa/bin/*; do
        [[ "$(basename "$linked")" != dsa-settings ]] || continue
        while read -r library; do
            [[ "$library" =~ ^(lib(c|m|dl|rt|pthread|resolv|gcc_s|stdc\+\+)|ld-linux[-a-z0-9_]*)\.so\.[0-9]+$ ]] \
                || die "$(basename "$linked") of $name links $library, which the package does not ask for"
        done < <(LC_ALL=C readelf -dW "$linked" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p')
    done
    echo "$name carries what Android runs with"
done
