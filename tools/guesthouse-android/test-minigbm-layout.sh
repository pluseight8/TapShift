#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: $0 PATCHED_MINIGBM_SOURCE" >&2
    exit 2
fi

recipe=$(cd -- "$(dirname -- "$0")" && pwd)
src=$(realpath -e -- "$1")
drm_flags=$(pkg-config --cflags --libs libdrm)
read -r -a drm <<< "$drm_flags"
tmp=$(mktemp -d "${TMPDIR:-/var/tmp}/tapshift-minigbm.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT

"${CC:-cc}" -std=gnu11 -D_GNU_SOURCE -D_FILE_OFFSET_BITS=64 -O1 -UNDEBUG \
    -ffunction-sections -fdata-sections -Wl,--gc-sections -pthread -I"$src" \
    "$recipe/test-minigbm-layout.c" "$src/drv.c" "$src/drv_helpers.c" "${drm[@]}" -o "$tmp/test"
"$tmp/test"
