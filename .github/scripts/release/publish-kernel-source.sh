#!/usr/bin/env bash
# Usage: ./.github/scripts/release/publish-kernel-source.sh --hosted|--hosted-macos --version <v> --arch arm64 <file>
#
# Adds the source of an arm64 kernel the release v<v> ships to that release, with its line in
# SHA256SUMS.txt and one line in the notes, because a release that ships a kernel ships its
# source. The kernel is the one Android runs with, which dsa-kernel runs as a program.
#
# --hosted: the kernel of the ARM64 Windows installers and the ARM64 Linux packages, as
# hosted-kernel-source-arm64.tar.gz. The x64 installer job publishes the x86_64 one's,
# hosted-kernel-source.tar.gz, with the release itself.
#
# --hosted-macos: the kernel of the macOS packages, which has patches of its own, as
# hosted-kernel-source-arm64-macos.tar.gz.
#
# Each job that ships the arm64 kernel calls it with the source of the kernel it ships, so the
# release carries the source whichever of them succeeds. A release that already carries the
# file keeps it when it is the same; another file means the jobs shipped different kernels, and
# that fails, since one file would then not be the source of both. Needs gh with GH_TOKEN and
# GH_REPO.

set -euo pipefail

die() {
    echo "publish-kernel-source: $*" >&2
    exit 1
}

version=""
arch=""
file=""
hosted=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --hosted) hosted=1; shift ;;
        --hosted-macos) hosted=macos; shift ;;
        --version) version="$2"; shift 2 ;;
        --arch) arch="$2"; shift 2 ;;
        -*) die "unknown argument $1" ;;
        *) file="$1"; shift ;;
    esac
done
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "the version $version is no release version"
[[ "$arch" == arm64 ]] || die "only the arm64 kernel's source is published here, not $arch's"
[[ -s "$file" ]] || die "the kernel source $file is missing or empty"

case "$hosted" in
    1)
        asset="hosted-kernel-source-$arch.tar.gz"
        marker="<!-- dsa-hosted-kernel-source-$arch -->"
        line_for() {
            echo "The kernel the ARM64 setup files and the ARM64 Linux packages install, which runs Android as a program of the computer, is built from **$asset** (SHA-256 \`$1\`)."
        }
        ;;
    macos)
        asset="hosted-kernel-source-$arch-macos.tar.gz"
        marker="<!-- dsa-hosted-kernel-source-$arch-macos -->"
        line_for() {
            echo "The kernel the macOS packages install, which runs Android as a program of the Mac, is built from **$asset** (SHA-256 \`$1\`)."
        }
        ;;
    *) die "say which kernel's source it is with --hosted or --hosted-macos" ;;
esac
tag="v$version"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sha256() {
    (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1
}
hash="$(sha256 "$file")"

if gh release view "$tag" --json assets --jq '.assets[].name' | grep -qxF "$asset"; then
    gh release download "$tag" --pattern "$asset" --dir "$work/published"
    if ! cmp -s "$work/published/$asset" "$file"; then
        die "$tag already carries a $asset that is not this one: the jobs that ship the $arch kernel took different kernels, so one source file cannot cover them; run the release again"
    fi
    echo "$tag already carries this $asset"
else
    cp "$file" "$work/$asset"
    gh release upload "$tag" "$work/$asset"
fi

gh release download "$tag" --pattern SHA256SUMS.txt --dir "$work" || die "the release $tag has no SHA256SUMS.txt"
sums="$work/SHA256SUMS.txt"
grep -v "  $asset\$" "$sums" > "$sums.new" || true
printf '%s  %s\n' "$hash" "$asset" >> "$sums.new"
if ! cmp -s "$sums.new" "$sums"; then
    mv "$sums.new" "$sums"
    gh release upload "$tag" "$sums" --clobber
fi

gh release view "$tag" --json body --jq .body > "$work/body.md"
if ! grep -qxF "$marker" "$work/body.md"; then
    line="$(line_for "$hash")"
    awk -v marker="$marker" -v line="$line" '
        { sub(/\r$/, "") }
        !placed && $0 == "Android is a trademark of Google LLC." { print marker; print line; print ""; placed = 1 }
        { print }
        END { if (!placed) { print ""; print marker; print line } }
    ' "$work/body.md" > "$work/notes.md"
    gh release edit "$tag" --notes-file "$work/notes.md"
fi
echo "$tag carries the source of its $arch kernel as $asset"
