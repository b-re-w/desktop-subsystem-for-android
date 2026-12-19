#!/usr/bin/env bash
# Steps of a core kernel build job that are the same for every kernel it builds.
#
#   core-build.sh setup   fetches the kernel's source if the cache had none, and puts ccache
#                         in front of the compiler for the steps after it
#   core-build.sh build   builds vmlinux (the configuration is already made), and says how
#                         many of the compiles the cache answered
#
# DSX_KERNEL_KEEP_GOING=1 goes on past a file that does not compile, so that one run lists
# every error. Without it the build stops at the first error, which ends the job in the time
# it takes to reach that file.
set -euo pipefail

command="${1:?usage: core-build.sh setup|build}"

case "$command" in
    setup)
        src="$GITHUB_WORKSPACE/.scratch/kernel-core/src"
        revision="$(grep -v '^#' dsx/kernel/linux/revision | tr -d '[:space:]')"
        if [[ ! -e "$src/Makefile" ]]; then
            mkdir -p "$src"
            git -C "$src" init -q
            git -C "$src" fetch -q --depth 1 https://android.googlesource.com/kernel/common "$revision"
            git -C "$src" checkout -q FETCH_HEAD
        fi
        echo "DSX_KERNEL_SRC=$src" >> "$GITHUB_ENV"
        # The kernel's build runs `clang` (LLVM=1). A link named clang that points at ccache,
        # found before the real one, makes every compile go through the cache, with no change
        # to the build's own command line. ccache finds the real clang further down the PATH.
        mkdir -p "$RUNNER_TEMP/ccache-bin" "$CCACHE_DIR"
        ln -sf "$(command -v ccache)" "$RUNNER_TEMP/ccache-bin/clang"
        echo "$RUNNER_TEMP/ccache-bin" >> "$GITHUB_PATH"
        ccache --version | head -n 1
        ccache --zero-stats
        ;;
    build)
        log="$RUNNER_TEMP/vmlinux.log"
        # The hit rate is shown whether the build ends well or not.
        trap 'echo "ccache, this build:"; ccache --show-stats' EXIT
        if ! dsx/kernel/linux/build.sh vmlinux 2>&1 | tee "$log"; then
            echo
            echo "the build failed. Each error once, with how many files hit it:"
            grep -E "error:|undefined .*symbol|No rule to make|did not keep" "$log" \
                | sed -E "s#^.*/(src|out[a-z-]*)/##; s/:[0-9]+:[0-9]+: /: /" | sort | uniq -c | sort -rn | head -n 200 || true
            # Not every failure says "error:" (a section mismatch does not), so the end of the
            # build's output is shown as it is, last, where the log is read first.
            echo "the end of the build's output:"
            tail -n 40 "$log"
            exit 1
        fi
        ;;
    *)
        echo "usage: core-build.sh setup|build" >&2
        exit 2
        ;;
esac
