#!/usr/bin/env bash
# Usage: ./.github/scripts/release/take-image.sh --lists <folder> --channel stable|prerelease
#                                                --major <n> --arch x86_64|arm64 --out <folder>
#                                                [--local <image folder>] [--kernel-source <file>]
#
# Fills <out> with the files of one Android image, for the macOS and Linux packages, which carry
# the image their first start boots. The image is the newest of Android <n> for <arch> on the
# signed image list of the channel: images-prerelease.json (images-prerelease-arm64.json) on
# the pre-release channel, which names the stable images too, and images.json
# (images-arm64.json) on the stable one. <lists> holds the lists the release job signed or the
# published ones it verified, so this reads only lists already checked against DSA's key. Each
# file is downloaded from where the list says and checked against the size and SHA-256 the list
# gives, so a package never carries a file the list does not vouch for.
#
# --local names an image folder this run made and kept as an artifact (a Development build's,
# whose list points at the run and serves nothing). When it is the image asked for, its files
# are taken from there, hard linked, instead of being downloaded.
#
# An image holds no kernel: the program carries the one Android runs with. The images published
# with DSA 1.0 to 1.2 do hold one (bzImage or Image), and a package that carries such an image
# ships that kernel without need and owes its source. So such an image is refused, and a release
# makes the images again. --kernel-source is for a Development build, which takes the newest
# published image as it is: the image is taken, and the source of its kernel, which the image's
# release holds beside it, is written to <file>. An image without a kernel writes nothing there.
#
# Prints the image's version.

set -euo pipefail

die() {
    echo "take-image: $*" >&2
    exit 1
}

sha256() {
    (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1
}

lists=""
channel=""
major=""
arch=""
out=""
local_dir=""
kernel_source=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --lists) lists="$2"; shift 2 ;;
        --channel) channel="$2"; shift 2 ;;
        --major) major="$2"; shift 2 ;;
        --arch) arch="$2"; shift 2 ;;
        --out) out="$2"; shift 2 ;;
        --local) local_dir="$2"; shift 2 ;;
        --kernel-source) kernel_source="$2"; shift 2 ;;
        *) die "unknown argument $1" ;;
    esac
done
[[ "$major" =~ ^[1-9][0-9]*$ ]] || die "name the Android major with --major"
case "$arch" in
    x86_64) suffix="" ;;
    arm64) suffix="-arm64" ;;
    *) die "the architecture is x86_64 or arm64, not $arch" ;;
esac
case "$channel" in
    stable | prerelease) ;;
    *) die "the channel is stable or prerelease, not $channel" ;;
esac
[[ -n "$out" ]] || die "name the output folder with --out"
rm -rf "$out"
mkdir -p "$out"

# The kernel an image of DSA 1.0 to 1.2 holds, given its files' names on standard input; nothing
# for an image without one.
kernel_in() {
    tr -d '\r' | grep -xE 'bzImage|Image' || true
}

# This run's own image, when it is the one asked for: Android <major> for <arch>.
if [[ -n "$local_dir" && -f "$local_dir/image.json" ]] \
    && [[ "$(jq -r .android_major "$local_dir/image.json")" == "$major" ]] \
    && [[ "$(jq -r .arch "$local_dir/image.json")" == "$arch" ]]; then
    for name in image.json $(jq -r '.files | keys[]' "$local_dir/image.json"); do
        ln -f "$local_dir/$name" "$out/$name" 2>/dev/null || cp "$local_dir/$name" "$out/$name"
    done
    if [[ -f "$local_dir/image.json.sig" ]]; then
        ln -f "$local_dir/image.json.sig" "$out/" 2>/dev/null || cp "$local_dir/image.json.sig" "$out/"
    fi
    version="$(jq -r .version "$out/image.json")"
    echo "$version"
    exit 0
fi

[[ -n "$lists" && -d "$lists" ]] || die "name the folder of the checked image lists with --lists"
list="$lists/images$suffix.json"
if [[ "$channel" == prerelease && -f "$lists/images-prerelease$suffix.json" ]]; then
    list="$lists/images-prerelease$suffix.json"
fi
[[ -f "$list" ]] || die "there is no image list for $arch ($(basename "$list")) in $lists"

# The newest by build and pre-release number (-<n>.<m>), as the service orders them.
entry="$(jq -c --argjson major "$major" '[.images[] | select(.android_major == $major)]
    | max_by([.build, ((.version | split("-")[2] // "" | split(".")[1] // "0") | tonumber? // 0)]) // empty' "$list")"
[[ -n "$entry" ]] || die "$(basename "$list") names no image of Android $major"
version="$(jq -r .version <<<"$entry")"
kernel="$(jq -r '.files[].name' <<<"$entry" | kernel_in)"
[[ -z "$kernel" || -n "$kernel_source" ]] \
    || die "the image $version on $(basename "$list") holds a kernel ($kernel) of its own, which nothing runs any more; make the images again (rebuild_images)"

while IFS=$'\t' read -r name url size sha; do
    [[ "$name" =~ ^[A-Za-z0-9._-]+$ ]] || die "the list names a file $name, which is no plain file name"
    curl -fsSL --retry 5 --retry-all-errors -o "$out/$name" "$url"
    actual_size="$(stat -c %s "$out/$name" 2>/dev/null || stat -f %z "$out/$name")"
    [[ "$actual_size" == "$size" ]] || die "$name of $version is $actual_size bytes, and the list says $size"
    [[ "$(sha256 "$out/$name")" == "$sha" ]] || die "$name of $version does not have the SHA-256 the list gives"
done < <(jq -r '.files[] | [.name, .url, (.size | tostring), .sha256] | @tsv' <<<"$entry")
[[ -f "$out/image.json" ]] || die "the image $version has no image.json on the list"
image_arch="$(jq -r .arch "$out/image.json")"
[[ "$image_arch" == "$arch" ]] || die "the image $version on $(basename "$list") is for $image_arch, not $arch"

# The source of the kernel the image holds, published beside the image in the same release.
if [[ -n "$kernel" ]]; then
    kernel_url="$(jq -r --arg kernel "$kernel" '.files[] | select(.name == $kernel) | .url' <<<"$entry")"
    mkdir -p "$(dirname "$kernel_source")"
    curl -fsSL --retry 5 --retry-all-errors -o "$kernel_source" "${kernel_url%/*}/kernel-source.tar.gz" \
        || die "the release of the image $version has no kernel-source.tar.gz beside its $kernel"
    [[ -s "$kernel_source" ]] || die "the source of the kernel of the image $version is empty"
fi
echo "$version"
