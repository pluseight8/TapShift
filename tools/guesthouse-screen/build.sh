#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
    printf 'Usage: %s <output directory> [pinned Guesthouse source tarball]\n' "$0" >&2
    exit 2
fi

recipe=$(cd -- "$(dirname -- "$0")" && pwd)
commit=c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7
checksum=23a3c371d5509efaf2c7e173a2bfa43e02d009bca05960c0cfcc202fb8c3a38e
source_archive=TapShift-Guesthouse-screen-source.tar.zst
mkdir -p -- "$1"
output=$(realpath -- "$1")
work=$(mktemp -d -- "${TMPDIR:-/tmp}/tapshift-screen.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

if [[ $# -eq 2 ]]; then
    archive=$(realpath -- "$2")
else
    archive="$work/guesthouse.tar.gz"
    curl --disable --fail --silent --show-error --location --retry 2 --connect-timeout 10 \
        --max-time 180 --proto '=https' --proto-redir '=https' \
        "https://codeload.github.com/ruxnlabs/guesthouse/tar.gz/$commit" -o "$archive"
fi
printf '%s  %s\n' "$checksum" "$archive" | sha256sum --strict --check
source="$work/guesthouse-screen-source"
mkdir -- "$source"
tar -xzf "$archive" -C "$source" --strip-components=1
# A caller can place TMPDIR beneath a checkout. Apply relative to the extracted tree.
(
    export GIT_CEILING_DIRECTORIES="$work"
    unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
    git -C "$source" apply "$recipe/android-super.patch" "$recipe/wayland-shm.patch"
    git -C "$source" apply "$recipe/qemu-dmabuf.patch"
    git -C "$source" apply "$recipe/android-touch.patch"
)
test -f "$source/linux/screen/src/frames/gpu_copy.rs"

export CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_INCREMENTAL=0
(
    cd -- "$source"
    cargo build --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- wayland::shm_pool::tests
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- android_ignores_both_super_keys
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- frames::dbus_frames::tests
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- frames::gpu_copy::tests
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-app-core --lib -- input::tests
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- wayland::input::tests
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- guest_picture_maps_local_position_and_rejects_letterbox
    cargo test --locked --release --jobs 4 --target-dir "$work/target" -p guesthouse-screen --lib -- session::touch_stick::tests
    cargo vendor --locked vendor-crates >> .cargo/config.toml
    cargo metadata --offline --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu >/dev/null
)
install -Dm755 "$work/target/release/guesthouse-screen" "$output/guesthouse-screen"
install -Dm644 "$source/LICENSE" "$output/LICENSE"
install -Dm644 "$source/THIRD-PARTY.md" "$output/THIRD-PARTY.md"
cp -- "$recipe/REBUILD.md" "$source/TAPSHIFT-BUILD.md"
tar -C "$work" --sort=name --owner=0 --group=0 --numeric-owner \
    -cf - "$(basename -- "$source")" | zstd -q -T2 -6 -o "$work/$source_archive"
install -m644 "$work/$source_archive" "$output/$source_archive"
(
    cd -- "$output"
    sha256sum guesthouse-screen | cut -d ' ' -f1 > guesthouse-screen.sha256
    sha256sum guesthouse-screen guesthouse-screen.sha256 LICENSE THIRD-PARTY.md "$source_archive" > SHA256SUMS
)
