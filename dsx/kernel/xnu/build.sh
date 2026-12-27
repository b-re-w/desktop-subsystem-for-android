#!/usr/bin/env bash
# Fetches the kernel's source and its tools at the pinned revisions, puts this folder's machine
# layer into it, and builds as far as the stage asked for:
#
#   build.sh fetch     the sources, with the patches and the machine layer in place
#   build.sh crypto    only the two libraries of cryptography (tests/crypto_test.py)
#   build.sh headers   also the build's own tools and the headers every file is compiled against
#   build.sh kernel    also the kernel, linked, and the image the host loads (out/kernel)
#
# It runs on Linux (x86_64) with clang and LLVM 20 (clang, lld, llvm), tcsh, bison, flex, m4,
# unifdef, perl, awk and uv. The kernel's own makefiles do the work; the tools they expect of
# macOS are named to them here.
#
# DSX_XNU_WORK           the folder for everything that is fetched and built, by default
#                        .scratch/xnu/<version>
# DSX_XNU_JOBS           compilers at once, by default one for each processor
# DSX_XNU_KEEP_GOING=1   goes on past a file that does not compile, to list every error
# DSX_XNU_UNDEFINED=list links although tools/undefined.txt does not name every symbol that
#                        nothing defines (tools/link.py)
# DSX_XNU_TYPES_NOT_KEPT_APART=1
#                        builds with a clang that cannot describe types (tools/builtins.h). The
#                        kernel then has a heap without that protection, and says so at start
# DSX_XNU_LLVM           the folder of clang and LLVM's programs, by default clang-20's
set -euo pipefail

stage="${1:-kernel}"
case "$stage" in
    fetch | crypto | headers | kernel) ;;
    *)
        echo "usage: build.sh [fetch|crypto|headers|kernel]" >&2
        exit 2
        ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
# shellcheck source=revision
. "$here/revision"

work="${DSX_XNU_WORK:-$repo/.scratch/xnu/$xnu_version}"
jobs="${DSX_XNU_JOBS:-$(nproc)}"
mkdir -p "$work"
work="$(cd "$work" && pwd)"
src="$work/src" obj="$work/obj" sdk="$work/sdk" bin="$work/bin" out="$work/out"
mkdir -p "$out"

# Fetches one repository of `revision` into a folder, at its commit and with nothing else in it.
fetch() {
    local name="$1" into="$2" url revision
    url="${1}_url" revision="${1}_revision"
    url="${!url}" revision="${!revision}"
    if [[ ! -e "$into/.git" ]]; then
        git init -q "$into"
        git -C "$into" remote add origin "$url"
        git -C "$into" config core.autocrlf false
    fi
    if [[ "$(git -C "$into" rev-parse -q --verify HEAD || true)" != "$revision" ]]; then
        git -C "$into" fetch -q --depth 1 origin "$revision"
        git -C "$into" checkout -q -f --detach "$revision"
        git -C "$into" clean -fdxq
    fi
    echo "$name $revision"
}

fetch bearssl "$work/bearssl"
fetch monocypher "$work/monocypher"
[[ "$stage" != crypto ]] || exit 0

# The kernel is fetched again only when it or a patch changed, so that a build goes on where the
# last one stopped.
patched="$(cat "$here/revision" "$here"/patches/*.patch | sha256sum | cut -d' ' -f1)"
if [[ "$(cat "$work/patched" 2>/dev/null || true)" != "$patched" ]]; then
    fetch xnu "$src"
    git -C "$src" reset -q --hard
    git -C "$src" clean -fdxq
    for patch in "$here"/patches/*.patch; do
        echo "applying $(basename "$patch")"
        git -C "$src" apply "$patch"
    done
    # Apple's corecrypto is in the kernel's repository under a licence that does not let what is
    # made with it be handed on. None of it stays: crypto/ is in its place.
    rm -rf "$src/EXTERNAL_HEADERS/corecrypto" "$src/osfmk/corecrypto" "$src/osfmk/arm64/corecrypto"
    echo "$patched" > "$work/patched"
fi
mkdir -p "$src/osfmk/hosted" "$src/EXTERNAL_HEADERS/corecrypto"
# Only what differs is written, so make does not compile what is the same again.
for file in "$here"/osfmk/hosted/* "$here/../linux/arch/hosted/include/asm/host_table.h" \
    "$here/crypto/dsx_crypto.h"; do
    into="$src/osfmk/hosted/$(basename "$file")"
    cmp -s "$file" "$into" || cp "$file" "$into"
done
# The numbers that go with the table are the same for every kernel. They are written down with the
# first one's, and taken from there.
numbers="$src/osfmk/hosted/host_numbers.h"
{
    echo '/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */'
    echo '/* Taken from dsx/kernel/linux/arch/hosted/include/asm by dsx/kernel/xnu/build.sh. */'
    echo '#ifndef _HOSTED_HOST_NUMBERS_H_'
    echo '#define _HOSTED_HOST_NUMBERS_H_'
    names='IRQ|ACCESS|READY|COUNTER|QUEUE|PAGE|OWNERS|LEFT|RUN|REGISTERS|WAIT|ASKS|DOOR|INSIDE'
    grep -hE "^#define HOSTED_((${names})_[A-Z_]+|REGISTERS|DEBUG_WORDS|STACK_NOTE)[[:space:]]+[(0-9]" \
        "$here"/../linux/arch/hosted/include/asm/{host,change_queue,mmu,door,inside,stack,lock_wait,processor_x86_64,vdso/gettimeofday}.h
    echo '#endif'
} > "$numbers.new"
if cmp -s "$numbers.new" "$numbers"; then rm "$numbers.new"; else mv "$numbers.new" "$numbers"; fi
for file in "$here"/crypto/include/corecrypto/*; do
    into="$src/EXTERNAL_HEADERS/corecrypto/$(basename "$file")"
    cmp -s "$file" "$into" || cp "$file" "$into"
done
fetch availability "$work/availability"
fetch libdispatch "$work/libdispatch"
fetch libpthread "$work/libpthread"
fetch mig "$work/mig"
fetch iig "$work/iig"
fetch minidarwin "$work/minidarwin"
[[ "$stage" != fetch ]] || exit 0

if [[ "$(uname -sm)" != "Linux x86_64" ]]; then
    echo "the kernel is built on Linux on x86_64, and this is $(uname -sm)" >&2
    exit 2
fi
llvm="${DSX_XNU_LLVM:-$(clang-20 -print-prog-name=clang | xargs dirname)}"
python="$(uv python find '>=3.11')"
missing=
for program in "$llvm/clang" "$llvm/clang++" "$llvm/ld64.lld" "$llvm/llvm-nm" "$python" \
    tcsh bison flex m4 unifdef perl awk; do
    command -v "$program" > /dev/null || missing="$missing $program"
done
if [[ -n "$missing" ]]; then
    echo "not found:$missing" >&2
    exit 2
fi

# A clang that cannot describe types to the kernel is used only when that was asked for.
types=()
if ! echo '__has_builtin(__builtin_xnu_type_signature)' | "$llvm/clang" -E -P - | grep -qx 1; then
    if [[ "${DSX_XNU_TYPES_NOT_KEPT_APART:-}" != 1 ]]; then
        cat >&2 <<EOF
$llvm/clang does not have __builtin_xnu_type_signature, __builtin_xnu_type_summary and
__builtin_xnu_types_compatible, with which the kernel keeps types apart in its heap. Build with
a clang that has them, or set DSX_XNU_TYPES_NOT_KEPT_APART=1 for a kernel without that
protection, which is for bringing the kernel up and must not run a guest's programs.
EOF
        exit 2
    fi
    types=(-DDSX_XNU_TYPES_NOT_KEPT_APART=1)
fi

script() {
    cat > "$1.new"
    chmod +x "$1.new"
    cmp -s "$1.new" "$1" && rm "$1.new" || mv "$1.new" "$1"
}

### The build's own tools ###################################################################

mkdir -p "$bin"

if [[ ! -x "$bin/migcom" ]]; then
    (
        cd "$work/mig/migcom.tproj"
        bison -y -d -o parser.c parser.y
        flex -o lexxer.c lexxer.l
        cc -O1 -w -std=gnu17 -DMIG_VERSION='"bootstrap_cmds-138"' -I. -I../compat/non_apple \
            -o "$bin/migcom" parser.c lexxer.c error.c global.c header.c mig.c routine.c \
            server.c statement.c string.c type.c user.c utils.c
    )
fi
script "$bin/mig" < "$work/mig/migcom.tproj/mig.sh"

if [[ ! -x "$bin/iig" ]]; then
    git -C "$work/iig" checkout -q -f
    (cd "$work/iig" && "$python" -I "$work/minidarwin/pkgs/xnu/patch-iig.py")
    c++ -std=c++17 -O1 -w -I"$work/iig/include" -o "$bin/iig" "$work"/iig/src/*.cpp
fi

resources="$("$llvm/clang" -print-resource-dir)"
target=(
    "--target=x86_64-apple-macos$macos_version"
    # A kernel has no atexit(): its destructors stay in the sections it runs itself.
    -fno-use-cxa-atexit -fno-register-global-dtors-with-atexit
    -mllvm -disable-atexit-based-global-dtor-lowering
    -fblocks -fno-asynchronous-unwind-tables -fno-unwind-tables
    -isystem "$resources/include" -idirafter "$sdk/usr/include"
    -include "$here/tools/builtins.h" "${types[@]}"
    -DOS_FIREHOSE_SPI=1
    "-ffile-prefix-map=$work=xnu" "-ffile-prefix-map=$here=dsx/kernel/xnu"
)
ccache="$(command -v ccache || true)"
# Warnings of another clang than Apple's say nothing of the kernel, so they are off. These are errors
# in every clang and stay so: a call of a function that no header declares, and a pointer to a
# function or a number in the place of one of another type. A file that is only warned of the last in
# its own project says so with -Wno-error=int-conversion, which has to come after these.
always=(
    -Werror=implicit-function-declaration -Werror=int-conversion
    -Werror=incompatible-function-pointer-types
)
for name in clang clang++; do
    # The makefiles' own flags come first, and among them ones only Apple's clang knows. They also
    # ask for a record of each command (-MJ), with which ccache keeps nothing. Nothing here reads
    # the records, so each is an empty file.
    script "$bin/$name" <<EOF
#!/usr/bin/env bash
arguments=() last=()
while ((\$#)); do
    case "\$1" in
        -Wno-error=int-conversion) last+=("\$1"); shift ;;
        -mno-implicit-sme) shift ;;
        -MJ) : > "\$2"; shift 2 ;;
        *) arguments+=("\$1"); shift ;;
    esac
done
exec ${ccache:+$(printf '%q' "$ccache")} $(printf '%q ' "$llvm/$name" "${target[@]}") "\${arguments[@]}" -Wno-everything ${always[*]} "\${last[@]}"
EOF
done

# The compiler of the build's own tools, without what is said to it of macOS.
script "$bin/host-cc" <<EOF
#!/usr/bin/env bash
arguments=()
while ((\$#)); do
    case "\$1" in
        -mmacosx-version-min=*) shift ;;
        -isysroot) shift 2 ;;
        *) arguments+=("\$1"); shift ;;
    esac
done
exec cc -w -include $(printf '%q' "$here/tools/host/host.h") -I$(printf '%q' "$here/tools/host") "\${arguments[@]}"
EOF
script "$bin/sysctl" <<'EOF'
#!/usr/bin/env bash
case "$*" in
    *hw.memsize*) echo $(($(getconf _PHYS_PAGES) * $(getconf PAGESIZE))) ;;
    *hw.ncpu* | *hw.physicalcpu* | *hw.logicalcpu*) nproc ;;
    *) echo "sysctl: the build asks for $*" >&2; exit 1 ;;
esac
EOF
script "$bin/install" <<'EOF'
#!/usr/bin/env bash
arguments=()
for argument in "$@"; do
    [[ "$argument" == -S ]] || arguments+=("$argument")
done
exec /usr/bin/install "${arguments[@]}"
EOF
# The image that is run is made from the linked kernel, so nothing is taken out here.
script "$bin/strip" <<'EOF'
#!/usr/bin/env bash
from= to=
while (($#)); do
    case "$1" in
        -o) to="$2"; shift 2 ;;
        -*) shift ;;
        *) from="$1"; shift ;;
    esac
done
exec cp "$from" "${to:-$from}"
EOF
script "$bin/xcrun" <<'EOF'
#!/usr/bin/env bash
echo "xcrun: the build asks Xcode for something it was not given: $*" >&2
exit 1
EOF
for tool in setsegname plutil link; do
    script "$bin/$tool" <<EOF
#!/usr/bin/env bash
exec $(printf '%q ' "$python" "$here/tools/$tool.py") "\$@"
EOF
done

### The headers the kernel is compiled against that are not in its repository ##############

if [[ "$(cat "$sdk/made" 2>/dev/null || true)" != "$patched" ]]; then
    mkdir -p "$sdk"/usr/{include/os,local/include/kernel/os,local/libexec,local/lib/kernel}
    cp "$here"/tools/sdk/*.h "$sdk/usr/include/"
    # Configuration headers that exported ones include. The kernel's build has its own, which
    # come first; outside of a component they say nothing.
    for name in mach_assert mach_debug mach_kdb mach_kgdb mach_kttimer mach_ldebug mach_lock_mon; do
        : > "$sdk/usr/include/$name.h"
    done
    availability="$sdk/usr/local/libexec/availability.pl"
    "$python" "$work/availability/availability" --av_version "$availability_version" \
        --preprocess "$work/availability/availability" "$availability"
    chmod +x "$availability"
    for template in "$work"/availability/templates/*.h; do
        name="$(basename "$template")"
        [[ "$name" != os_availability.h ]] || name=os/availability.h
        "$python" "$availability" --preprocess "$template" "$sdk/usr/include/$name"
        # The kernel's own copies must be of the same release as the script that adds to them.
        case "$name" in
            Availability*) cp "$sdk/usr/include/$name" "$src/EXTERNAL_HEADERS/$name" ;;
        esac
    done
    cp "$work"/libdispatch/os/*.h "$sdk/usr/local/include/kernel/os/"
    cp -R "$work"/libpthread/include/. "$sdk/usr/local/include/kernel/"
    support="$work/minidarwin/pkgs/xnu/support"
    for name in TrustCache CodeSignature CoreEntitlements; do
        cp -R "$support/$name" "$sdk/usr/local/include/kernel/"
    done
    cp -R "$support/TrustCache" "$sdk/usr/include/"
    echo "$patched" > "$sdk/made"
fi

# A file of Apple's corecrypto that came back, by a new revision or another repository, stops the
# build before anything is made with it.
while IFS= read -r file; do
    if ! cmp -s "$file" "$here/crypto/include/corecrypto/$(basename "$file")"; then
        echo "this is not a file of dsx/kernel/xnu/crypto: $file" >&2
        exit 1
    fi
done < <(find "$src" "$sdk" -name .git -prune -o -path '*/corecrypto/*' -type f -print)

### The kernel ##############################################################################

export PATH="$bin:$PATH"
export LC_ALL=C TZ=UTC
# The same source gives the same kernel: its version line has the source's date, not the build's.
KERNEL_BUILD_DATE="$(git -C "$src" show -s --format=%cd --date='format-local:%a %b %e %H:%M:%S UTC %Y' HEAD)"
export KERNEL_BUILD_DATE
export KERNEL_BUILD_OBJROOT="xnu-$xnu_version/RELEASE_X86_64"
export DSX_XNU_LLVM="$llvm" DSX_XNU_MACOS="$macos_version"
export DSX_XNU_OBJECTS="$obj/firehose_buffer.o"
crypto=("$here"/crypto/*.c "$work/monocypher/src/monocypher.c")
while IFS= read -r file; do crypto+=("$work/bearssl/src/$file"); done < "$here/crypto/bearssl.files"
for file in "${crypto[@]}"; do
    DSX_XNU_OBJECTS+=" $obj/crypto/$(basename "$file" .c).o"
done
threads=("$work"/libpthread/kern/kern_{support,synch}.c "$here/threads/register.c")
for file in "${threads[@]}"; do
    DSX_XNU_OBJECTS+=" $obj/pthread/$(basename "$file" .c).o"
done

mkdir -p "$obj"
variables=(
    "SRCROOT=$src" "OBJROOT=$obj" "DSTROOT=$work/dst" "SYMROOT=$work/sym"
    "SDKROOT=$sdk" "SDKROOT_RESOLVED=$sdk" HOST_SDKROOT_RESOLVED=/
    PLATFORM=MacOSX "SDKVERSION=$macos_version" "HOST_OS_VERSION=$macos_version"
    "TARGET_CONFIGS=RELEASE X86_64 NONE" ARCH_STRING_FOR_CURRENT_MACHINE_CONFIG=x86_64
    "RC_DARWIN_KERNEL_VERSION=$darwin_version"
    "RC_ProjectNameAndSourceVersion=xnu-$xnu_version" "RC_ProjectSourceVersion=$xnu_version"
    BUILD_LTO=0 BUILD_WERROR=0 BOUND_CHECKS=0 BUILD_DSYM=0 DO_CTFMERGE=0
    "MAKEJOBS=-j$jobs"
    "CC=$bin/clang" "CXX=$bin/clang++" "MIGCC=$bin/clang" "MIG=$bin/mig" "MIGCOM=$bin/migcom"
    "IIG=$bin/iig" "LD=$bin/link" "NM=$llvm/llvm-nm" "STRIP=$bin/strip"
    "SEG_HACK=$bin/setsegname" "PLUTIL=$bin/plutil" "INSTALL=$bin/install"
    "UNIFDEF=$(command -v unifdef)" "PYTHON=$python"
    "HOST_CC=$bin/host-cc" "HOST_CXX=$bin/host-cc" HOST_CFLAGS= HOST_CXXFLAGS=
    HOST_BISON=bison HOST_FLEX=flex HOST_GM4=m4
    # Linux's programs are not signed as macOS's are.
    HOST_CODESIGN=true HOST_CODESIGN_ALLOCATE=true
    # An archive of the kernel's objects, for linking it into a kernel collection.
    KERNEL_STATIC_LINK_TARGETS=
    # What a build as far as the linked kernel does not call.
    LIPO=false LIBTOOL=false OTOOL=false NMEDIT=false DSYMUTIL=false OBJDUMP=false
    CTFINSERT=false CTFCONVERT=false CTFMERGE=false CTFDUMP=false
    DOCC=false GIT=false SCAN_BUILD=false EMBEDDED_DEVICE_MAP=false "XCRUN=$bin/xcrun"
)
run_make() {
    local goal="$1" log="$out/$1.log" keep=()
    [[ "${DSX_XNU_KEEP_GOING:-}" != 1 ]] || keep=(-k)
    echo "make $goal (log: $log)"
    if ! make --output-sync=recurse "${keep[@]}" -C "$src" "-j$jobs" "${variables[@]}" "$goal" \
        > "$log" 2>&1; then
        # The first errors say why; what follows from them is in the log.
        grep -nE 'error:|Error [0-9]+$|No rule to make|not found|symbols that nothing defines' "$log" |
            head -80 >&2 || true
        echo "--- the end of $log" >&2
        tail -20 "$log" >&2
        return 1
    fi
}

run_make exporthdrs
[[ "$stage" != headers ]] || exit 0

# The kernel's side of the log buffers it shares with processes, which Apple builds as a library
# from libdispatch.
includes=()
for folder in "$src"/{osfmk,bsd,libkern,pexpert,libkern/firehose} "$obj/EXPORT_HDRS/libkern/firehose" \
    "$src/EXTERNAL_HEADERS" "$work/libdispatch" "$work/libdispatch/src/firehose" \
    "$sdk/usr/local/include/kernel" "$obj"/EXPORT_HDRS/{osfmk,bsd,libkern,pexpert}; do
    includes+=(-I "$folder")
done
"$bin/clang" -mkernel -ffreestanding -nostdlibinc -std=gnu17 -O2 \
    -DKERNEL=1 -DKERNEL_PRIVATE=1 -DXNU_KERNEL_PRIVATE=1 -D__LITTLE_ENDIAN__ \
    -DDISPATCH_USE_DTRACE=0 -DOS_ATOMIC_CONFIG_MEMORY_ORDER_DEPENDENCY=1 \
    -DOS_ATOMIC_CONFIG_STARVATION_FREE_ONLY=0 "${includes[@]}" \
    -c "$work/libdispatch/src/firehose/firehose_buffer.c" -o "$obj/firehose_buffer.o"

# The cryptography, which sees nothing of the kernel. Only general registers are used, as in all of
# the kernel: the others hold what a program left in them.
mkdir -p "$obj/crypto"
printf '%s\0' "${crypto[@]}" | xargs -0 -P "$jobs" -I{} sh -c '
    file="$1" into="$2"; shift 2
    exec "$@" -c "$file" -o "$into/$(basename "$file" .c).o"' sh {} "$obj/crypto" \
    "$bin/clang" -mkernel -msoft-float -ffreestanding -nostdlibinc -std=gnu17 -O2 \
    -fno-strict-aliasing -DBR_AES_X86NI=0 -DBR_SSE2=0 -DBR_RDRAND=0 -DBR_USE_URANDOM=0 -DBR_USE_GETENTROPY=0 \
    -DBR_USE_UNIX_TIME=0 -I "$here/crypto/library" -I "$here/crypto/include" \
    -I "$work/bearssl/inc" -I "$work/bearssl/src" -I "$work/monocypher/src"

# The kernel's side of the threads of programs. On a Mac it is an extension the boot loader brings,
# which the kernel cannot start its BSD side without. So it is compiled as an extension is, without
# what the headers show to the kernel alone, and linked in. threads/register.c is in the place of
# what an extension does when it is loaded.
#
# libpthread hands pointers to functions that take a user address or a uintptr_t, all of 64 bits here,
# and its own project (xcodescripts/kext.xcconfig) makes no error of that. So it is a warning for
# these files, and stays an error in the kernel.
mkdir -p "$obj/pthread"
includes=()
for folder in "$work"/libpthread/{private,include,} "$obj"/EXPORT_HDRS/{osfmk,bsd,libkern,pexpert,iokit} \
    "$src/EXTERNAL_HEADERS" "$sdk/usr/local/include/kernel"; do
    includes+=(-I "$folder")
done
failed=()
for file in "${threads[@]}"; do
    "$bin/clang" -mkernel -msoft-float -ffreestanding -nostdlibinc -std=gnu17 -O2 \
        -DKERNEL=1 -DKERNEL_PRIVATE=1 -DPRIVATE=1 -DAPPLE=1 -D__LITTLE_ENDIAN__ \
        -Wno-error=int-conversion -DABSOLUTETIME_SCALAR_TYPE=1 -D__PTHREAD_EXPOSE_INTERNALS__=1 \
        -Dport_name_to_thread=dsx_port_name_to_thread "${includes[@]}" \
        -c "$file" -o "$obj/pthread/$(basename "$file" .c).o" || {
        [[ "${DSX_XNU_KEEP_GOING:-}" == 1 ]] || exit 1
        failed+=("$file")
    }
done

linked="$obj/RELEASE_X86_64/kernel.unstripped.noctf"
built=0
run_make build || built=$?
for file in undefined.txt map; do
    [[ ! -e "$linked.$file" ]] || cp "$linked.$file" "$out/kernel.$file"
done
if ((${#failed[@]})); then
    echo "these files of libpthread did not compile, and the errors are above: ${failed[*]}" >&2
    exit 1
fi
[[ "$built" == 0 ]] || exit "$built"

"$python" "$here/tools/macho_to_elf.py" "$linked" "$out/kernel"
# Whoever is given the kernel is given these.
mkdir -p "$out/licences"
cp "$src/APPLE_LICENSE" "$out/licences/xnu.txt"
cp "$work/bearssl/LICENSE.txt" "$out/licences/bearssl.txt"
cp "$src/APPLE_LICENSE" "$out/licences/libpthread.txt"
cp "$work/monocypher/LICENCE.md" "$out/licences/monocypher.md"
cp "$work/minidarwin/LICENSE" "$out/licences/minidarwin.txt"
echo "$out/kernel"
