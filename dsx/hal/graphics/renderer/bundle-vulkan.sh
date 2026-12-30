#!/usr/bin/env bash
# Puts what a renderer program needs on a Mac without Homebrew into a folder of the installed app:
# the libraries it links from where it was built, the Vulkan loader, and MoltenVK with its
# description.
#
# Usage: bundle-vulkan.sh <renderer program> <folder> <the folder from the program>
#                         <description to write> <the folder from the description>
#
# The program is pointed at the copies, so it is signed after this, and so is each library.
# DSX_VULKAN_LOADER and DSX_MOLTENVK name the two libraries, which otherwise are Homebrew's
# (vulkan-loader, molten-vk). Without a loader there is nothing to draw with, which is an error; a
# missing MoltenVK is said, and the renderer then needs it installed.
set -euo pipefail

usage="usage: bundle-vulkan.sh <program> <folder> <folder from the program> <description> <folder from the description>"
program="${1:?$usage}"
folder="${2:?$usage}"
from_program="${3:?$usage}"
description="${4:?$usage}"
from_description="${5:?$usage}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

of_brew() {
    command -v brew >/dev/null || return 0
    local prefix
    prefix="$(brew --prefix "$1" 2>/dev/null)" || return 0
    echo "$prefix/lib/$2"
}

mkdir -p "$folder"
while read -r dependency; do
    case "$dependency" in
        /usr/lib/* | /System/* | @*) continue ;;
    esac
    name="$(basename "$dependency")"
    cp "$dependency" "$folder/$name"
    chmod u+w "$folder/$name"
    install_name_tool -id "@rpath/$name" "$folder/$name"
    install_name_tool -change "$dependency" "$from_program/$name" "$program"
done < <(otool -L "$program" | tail -n +2 | awk '{print $1}')

# The renderer opens the loader by name when it runs, so nothing above listed it.
loader="${DSX_VULKAN_LOADER:-$(of_brew vulkan-loader libvulkan.dylib)}"
if [[ -z "$loader" || ! -f "$loader" ]]; then
    echo "the Vulkan loader was not found (set DSX_VULKAN_LOADER); the renderer needs it" >&2
    exit 1
fi
bash "$here/bundle-vulkan-loader.sh" "$loader" "$folder"

moltenvk="${DSX_MOLTENVK:-$(of_brew molten-vk libMoltenVK.dylib)}"
if [[ -z "$moltenvk" || ! -f "$moltenvk" ]]; then
    echo "MoltenVK was not found (set DSX_MOLTENVK); the renderer needs it installed" >&2
    exit 0
fi
cp "$moltenvk" "$folder/libMoltenVK.dylib"
mkdir -p "$(dirname "$description")"
cat > "$description" <<JSON
{
    "file_format_version": "1.0.0",
    "ICD": {
        "library_path": "$from_description/libMoltenVK.dylib",
        "api_version": "1.2.0",
        "is_portability_driver": true
    }
}
JSON
