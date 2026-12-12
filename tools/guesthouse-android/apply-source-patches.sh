#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: $0 LINEAGE_SOURCE" >&2
    exit 2
fi

recipe=$(cd -- "$(dirname -- "$0")" && pwd)
source_tree=$(realpath -e -- "$1")
surfaceflinger="$source_tree/frameworks/native"
minigbm="$source_tree/external/minigbm-upstream"
virt_common="$source_tree/device/virt/virt-common"
virtio="$source_tree/device/virt/virtio_x86_64"

test "$(git -C "$surfaceflinger" rev-parse --verify HEAD)" = a96adf2c6e62dbb22299cd83bbb9ea4bc569e985 || {
    echo 'Unexpected revision of frameworks/native.' >&2
    exit 1
}
test "$(git -C "$minigbm" rev-parse --verify HEAD)" = 0111c9e1033106dc85899eea1076e4579200d75b || {
    echo 'Unexpected revision of external/minigbm-upstream.' >&2
    exit 1
}
test "$(git -C "$virt_common" rev-parse --verify HEAD)" = 5da818292d9a66cf282e909287fdab14eb80711b || {
    echo 'Unexpected revision of device/virt/virt-common.' >&2
    exit 1
}
test "$(git -C "$virtio" rev-parse --verify HEAD)" = 0e8571a0d7fce749856e9dea72e99a8a83f8f9b4 || {
    echo 'Unexpected revision of device/virt/virtio_x86_64.' >&2
    exit 1
}

prepare() {
    local project=$1 patch=$2
    if git -C "$project" apply --reverse --check "$recipe/$patch" 2>/dev/null; then
        return
    fi
    git -C "$project" apply --check "$recipe/$patch"
    pending_projects+=("$project")
    pending_patches+=("$patch")
}

pending_projects=()
pending_patches=()
prepare "$surfaceflinger" surfaceflinger-graphics-ready.patch
prepare "$minigbm" minigbm-virtio-layout.patch
prepare "$minigbm" minigbm-map-errors.patch
prepare "$minigbm" minigbm-r8-transfer-level.patch
prepare "$virt_common" virt-common-firmware-path.patch
prepare "$virtio" native-bridge-renderscript.patch
for i in "${!pending_projects[@]}"; do
    git -C "${pending_projects[i]}" apply "$recipe/${pending_patches[i]}"
done
