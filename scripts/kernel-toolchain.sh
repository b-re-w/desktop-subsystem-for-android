#!/usr/bin/env bash
# The part of the kernel compile check that runs inside the build environment, the WSL
# distribution scripts/kernel-toolchain.ps1 makes. scripts/kernel-toolchain.ps1 and
# scripts/compile-check.ps1 pass it in on standard input, so the copy Windows checks out with
# CRLF line endings never has to run as it is.
#
#   setup <worktree> <bare clone>    install the tools, check out the pinned revision, configure
#                                    the kernel and generate its headers; nothing done twice
#   check <worktree> --all           compile every file of arch/hosted
#   check <worktree> <file>...       compile these files (paths under dsx/kernel/linux/)
#
# <worktree> is the checkout's path as this distribution sees it (/mnt/d/...). Everything it
# makes stays in /root/dsx-kernel, on the distribution's own disk.
set -euo pipefail

home=/root/dsx-kernel
src="$home/src"
out="$home/out"
mirror="$home/linux"
# The packages the "Core kernel test" workflow installs, with make and git, which its runner
# has already.
packages=(clang lld llvm flex bison bc libelf-dev pahole erofs-utils cpio make git ca-certificates)
# Four cores, as every compile check on this machine. build.sh asks nproc, which reads this.
export OMP_NUM_THREADS=4
flags=(-C "$src" "O=$out" ARCH=hosted LLVM=1 CLANG_TARGET_FLAGS_hosted=x86_64-linux-gnu -j4)

say() { echo "kernel-toolchain: $*" >&2; }

revision_of() { grep -v '^#' "$1/dsx/kernel/linux/revision" | tr -d '[:space:]'; }

# Copies the worktree's dsx/kernel/linux into $mirror without carriage returns. A file whose
# content did not change keeps its time, so make compiles again only what changed.
sync_tree() {
    local from="$1/dsx/kernel/linux" to="$2" file rel
    mkdir -p "$to"
    while IFS= read -r -d '' file; do
        rel="${file#"$from"/}"
        mkdir -p "$(dirname "$to/$rel")"
        tr -d '\r' <"$file" >"$to/$rel.sync"
        if cmp -s "$to/$rel.sync" "$to/$rel"; then
            rm "$to/$rel.sync"
        else
            mv "$to/$rel.sync" "$to/$rel"
        fi
        # The Windows disk shows every file as executable, so only the scripts are made so.
        if [[ "$rel" == *.sh ]]; then chmod +x "$to/$rel"; fi
    done < <(find "$from" -type f -print0)
    # A file the worktree no longer has goes too.
    while IFS= read -r -d '' file; do
        rel="${file#"$to"/}"
        [[ -e "$from/$rel" ]] || rm "$file"
    done < <(find "$to" -type f -print0)
}

# arch/hosted of the kernel's tree follows the mirror the same way.
sync_arch() {
    local from="$mirror/arch/hosted" to="$src/arch/hosted" file rel
    while IFS= read -r -d '' file; do
        rel="${file#"$from"/}"
        if ! cmp -s "$file" "$to/$rel"; then
            mkdir -p "$(dirname "$to/$rel")"
            cp "$file" "$to/$rel"
        fi
    done < <(find "$from" -type f -print0)
    while IFS= read -r -d '' file; do
        rel="${file#"$to"/}"
        [[ -e "$from/$rel" ]] || rm "$file"
    done < <(find "$to" -type f -print0)
}

# What the configuration is made from: when it changes, the kernel is configured again.
config_key() {
    cat "$mirror/revision" "$mirror/arch/hosted/configs/"* | sha256sum | cut -d' ' -f1
    find "$mirror/arch/hosted" -name 'Kconfig*' -type f -print0 | sort -z | xargs -0 cat | sha256sum | cut -d' ' -f1
}

configure() {
    say "configuring the kernel and generating its headers (build.sh config, prepare)"
    DSX_KERNEL_SRC="$src" DSX_KERNEL_OUT="$out" nice -n 19 "$mirror/build.sh" prepare
    config_key >"$home/configured"
}

setup() {
    local worktree="$1" bare="$2" revision missing=()
    revision="$(revision_of "$worktree")"
    mkdir -p "$home"

    for package in "${packages[@]}"; do
        dpkg-query -W -f='${Status}' "$package" 2>/dev/null | grep -q 'ok installed' ||
            missing+=("$package")
    done
    if ((${#missing[@]})); then
        say "installing ${missing[*]}"
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -q
        apt-get install -y -q "${missing[@]}"
        apt-get clean
    else
        say "the build tools are installed"
    fi

    if [[ "$(cat "$home/revision" 2>/dev/null)" != "$revision" || ! -e "$src/Makefile" ]]; then
        say "checking out $revision into $src"
        rm -rf "$src" "$out" "$home/configured"
        mkdir -p "$src"
        # Git reads a pack on the Windows disk in small pieces, which takes many minutes
        # through WSL's file sharing. Copied whole, it takes seconds, and the copy becomes the
        # checkout's own repository.
        if [[ -e "$bare/HEAD" ]]; then
            cp -r "$bare" "$src/.git"
            git -C "$src" config core.bare false
        else
            git init -q "$src"
        fi
        if ! git -C "$src" cat-file -e "$revision^{commit}" 2>/dev/null; then
            say "the clone at $bare does not have $revision; fetching it from android.googlesource.com"
            git -C "$src" fetch -q --depth 1 https://android.googlesource.com/kernel/common "$revision"
        fi
        git -C "$src" checkout -q -f --detach "$revision"
        echo "$revision" >"$home/revision"
    else
        say "the kernel's source is at $revision"
    fi

    sync_tree "$worktree" "$mirror"
    if [[ "$(config_key)" != "$(cat "$home/configured" 2>/dev/null)" || ! -e "$out/include/generated/autoconf.h" ]]; then
        configure
    else
        say "the kernel is configured and its headers are generated"
    fi
    say "ready: $src, output in $out"
}

# The make target that compiles one file of arch/hosted.
target_of() {
    case "$1" in
        */asm-offsets.c) echo "${1%.c}.s" ;;
        *.lds.S) echo "${1%.S}" ;;
        *.c | *.S) echo "${1%.*}.o" ;;
    esac
}

check() {
    local worktree="$1" all=0 file targets=() headers=0 others=() status=0 log
    shift
    [[ "${1:-}" == --all ]] && { all=1; shift; }

    if [[ ! -e "$src/Makefile" || ! -e "$home/configured" ]]; then
        say "the build environment is not set up; run: pwsh scripts/kernel-toolchain.ps1"
        return 3
    fi
    if [[ "$(revision_of "$worktree")" != "$(cat "$home/revision")" ]]; then
        say "this worktree pins $(revision_of "$worktree"), the build environment has $(cat "$home/revision"); run: pwsh scripts/kernel-toolchain.ps1"
        return 3
    fi

    sync_tree "$worktree" "$mirror"
    if [[ "$(config_key)" != "$(cat "$home/configured")" ]]; then
        # build.sh puts arch/hosted in afresh, so every object is compiled again afterwards.
        configure
    else
        sync_arch
    fi

    if ((all)); then
        targets=(arch/hosted/)
    else
        for file in "$@"; do
            case "$file" in
                arch/hosted/*.h) headers=1 ;;
                arch/hosted/*.c | arch/hosted/*.S)
                    [[ -e "$mirror/$file" ]] && targets+=("$(target_of "$file")") ;;
                tests/*.S) others+=("$file") ;;
            esac
        done
        # A header is checked by compiling what includes it: every file of the architecture,
        # and files of the kernel's own that include the architecture's headers most.
        ((headers)) && targets+=(arch/hosted/ init/main.o kernel/sched/core.o mm/memory.o fs/namei.o \
            mm/huge_memory.o mm/khugepaged.o mm/pgtable-generic.o mm/pagewalk.o \
            kernel/events/hw_breakpoint.o fs/proc/task_mmu.o mm/mprotect.o mm/mremap.o \
            mm/migrate.o mm/rmap.o mm/madvise.o mm/gup.o mm/userfaultfd.o)
    fi

    log="$(mktemp)"
    if ((${#targets[@]})); then
        say "compiling ${targets[*]}"
        nice -n 19 make -k -s "${flags[@]}" "${targets[@]}" 2>&1 | tee "$log" || status=${PIPESTATUS[0]}
    fi
    for file in "${others[@]}"; do
        say "compiling $file"
        nice -n 19 clang --target=x86_64-linux-gnu -c -o /dev/null "$mirror/$file" 2>&1 | tee -a "$log" ||
            status=${PIPESTATUS[0]}
    done
    if ((${#targets[@]} + ${#others[@]} == 0)); then
        say "no kernel C, assembly or header file changed; nothing to compile"
    fi

    if ((status)); then
        echo
        echo "The kernel's compile check failed. The errors:"
        grep -E "error:|undefined .*symbol|No rule to make|\*\*\*" "$log" |
            sed -E "s#$src/##; s#$out/##" || tail -n 40 "$log"
    else
        say "compiled cleanly"
    fi
    rm -f "$log"
    return "$status"
}

case "${1:-}" in
    setup) shift; setup "$@" ;;
    check) shift; check "$@" ;;
    *) echo "usage: kernel-toolchain.sh setup <worktree> <bare clone> | check <worktree> [--all | <file>...]" >&2; exit 2 ;;
esac
