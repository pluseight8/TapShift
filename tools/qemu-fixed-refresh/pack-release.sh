#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 ]]; then
    echo "Usage: $0 SOURCES QEMU_ELF OUTPUT_DIRECTORY" >&2
    exit 2
fi

recipe=$(cd -- "$(dirname -- "$0")" && pwd)
sources=$(realpath -- "$1")
binary=$(realpath -- "$2")
mkdir -p -- "$3"
output=$(realpath -- "$3")
pin="$recipe/qemu-120.sha256"
if [[ ! -f $pin ]]; then
    pin="$recipe/../../src/runtime/arm64/qemu-120.sha256"
fi

expected=$(cat "$pin")
printf '%s  %s\n' "$expected" "$binary" | sha256sum --strict --check
readelf -d "$binary" | grep -F 'Library rpath: [$ORIGIN/lib]'

work=$(mktemp -d -- "$output/.qemu-package.XXXXXXXX")
trap 'rm -rf -- "${work:?}"' EXIT
archive="$work/TapShift-QEMU-120Hz-source"
mkdir -p "$archive/recipe" "$archive/upstream" "$archive/libraries"

copy_verified_sources() {
    local directory=$1 file
    (cd "$sources/$directory" && sha256sum --strict --check "$2")
    while read -r _ file; do
        mkdir -p "$archive/$directory/$(dirname -- "$file")"
        cp --reflink=auto -- "$sources/$directory/$file" "$archive/$directory/$file"
        chmod 644 -- "$archive/$directory/$file"
    done < "$2"
}
copy_verified_sources upstream "$recipe/upstream.sha256"
chmod 755 -- "$archive/upstream/ruxn/packaging/build-release.sh"
copy_verified_sources libraries "$recipe/ubuntu-library-sources.sha256"

cp "$sources/LIBRARIES.txt" "$archive/"
cp "$recipe/"{Containerfile,build-release.sh,pack-release.sh,fixed-refresh-rate.patch,README.md,SOURCES.md,edid-check.c} "$archive/recipe/"
cp "$recipe/"{upstream,ubuntu-indices,ubuntu-library-sources}.sha256 "$archive/recipe/"
cp "$pin" "$archive/recipe/qemu-120.sha256"
cp "$recipe/SOURCES.md" "$archive/README.md"
tar -xJf "$archive/upstream/qemu.tar.xz" --strip-components=1 -C "$work" \
    qemu-11.1.3/COPYING qemu-11.1.3/COPYING.LIB qemu-11.1.3/LICENSE
cp "$work/"{COPYING,COPYING.LIB,LICENSE} "$archive/"
(
    cd "$archive"
    find . -type f ! -path './SHA256SUMS' -print0 | LC_ALL=C sort -z | xargs -0 sha256sum >SHA256SUMS
)

tar --format=gnu --sort=name --mtime='2026-12-11 07:00:00 UTC' --owner=0 --group=0 --numeric-owner \
    --mode='u=rwX,g=rX,o=rX' -cf - -C "$work" "${archive##*/}" |
    zstd -q -T1 -10 -o "$work/TapShift-QEMU-120Hz-source.tar.zst"
install -m 755 "$binary" "$work/qemu-system-x86_64"
for file in qemu-system-x86_64 COPYING COPYING.LIB LICENSE TapShift-QEMU-120Hz-source.tar.zst; do
    mv -T -- "$work/$file" "$output/$file"
done
