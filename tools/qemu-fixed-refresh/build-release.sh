#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 1 || $# > 2 ]]; then
    echo "Usage: $0 OUTPUT_DIRECTORY [UNPACKED_SOURCE_BUNDLE]" >&2
    exit 2
fi

recipe=$(cd -- "$(dirname -- "$0")" && pwd)
mkdir -p -- "$1"
output=$(realpath -- "$1")
cache=${2:-}
if [[ -z $cache && -f $recipe/../SHA256SUMS ]]; then
    cache="$recipe/.."
fi
work=$(mktemp -d "${TMPDIR:-/var/tmp}/tapshift-qemu-build.XXXXXXXX")
cleanup() {
    if [[ $? == 0 ]]; then
        rm -rf -- "${work:?}"
    else
        printf 'Build files: %s\n' "$work" >&2
    fi
}
trap cleanup EXIT
sources="$work/source"
upstream="$sources/upstream"
mkdir -p "$upstream" "$sources/libraries" "$work/tree" "$work/context"

fetch() {
    curl --disable --proto '=https' --proto-redir '=https' -fLSs --retry 3 -o "$1" "$2"
}

if [[ -n $cache ]]; then
    cp -a --reflink=auto -- "$cache/upstream/." "$upstream/"
    cp -a --reflink=auto -- "$cache/libraries/." "$sources/libraries/"
else
    fetch "$upstream/qemu.tar.xz" https://download.qemu.org/qemu-11.1.3.tar.xz
    git clone --quiet --depth 1 --branch virglrenderer-1.3.0 \
        https://gitlab.freedesktop.org/virgl/virglrenderer.git "$work/virgl"
    virgl=ca50e008863837e094747a69974dde3ae148aeaa
    test "$(git -C "$work/virgl" rev-parse HEAD)" = "$virgl"
    git -C "$work/virgl" archive --format=tar --prefix=virglrenderer-source/ "$virgl" >"$upstream/virglrenderer.tar"
    ruxn=c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7
    while read -r _ path; do
        [[ $path == ruxn/* ]] || continue
        mkdir -p "$upstream/$(dirname -- "$path")"
        fetch "$upstream/$path" "https://raw.githubusercontent.com/ruxnlabs/guesthouse/$ruxn/${path#ruxn/}"
    done < "$recipe/upstream.sha256"
fi
(cd "$upstream" && sha256sum --strict --check "$recipe/upstream.sha256")
cp -a "$upstream/ruxn/." "$work/tree/"
mkdir "$work/tree/qemu-source"
tar -xJf "$upstream/qemu.tar.xz" --strip-components=1 -C "$work/tree/qemu-source"
tar -xf "$upstream/virglrenderer.tar" -C "$work/tree"
git -C "$work/tree/qemu-source" apply "$work/tree/qemu/"{qemu-gpupv,qemu-host-loopback}.patch
printf '%s  %s\n' af7479156feef5b47d15dce1511e98c62e53af3a8f80c9c8d1cbe42294d2404b "$recipe/fixed-refresh-rate.patch" | sha256sum --strict --check
git -C "$work/tree/qemu-source" apply "$recipe/fixed-refresh-rate.patch"
printf '%s  %s\n' b1bb58003707f8f10859a315a72ebb21c3a66321916bdb9ad7c0e2f290f6f463 "$recipe/gl-core.patch" | sha256sum --strict --check
git -C "$work/tree/qemu-source" apply "$recipe/gl-core.patch"
git -C "$work/tree/virglrenderer-source" apply "$recipe/drm-render-node.patch"
git -C "$work/tree/virglrenderer-source" apply "$recipe/gbm-shared-resource.patch"
git -C "$work/tree/virglrenderer-source" apply "$recipe/arc-linear-nv12.patch"

cp "$recipe/"{Containerfile,ubuntu-indices.sha256} "$work/context/"
ca="$work/context/ca-certificates.deb"
fetch "$ca" https://snapshot.ubuntu.com/ubuntu/20261211T070000Z/pool/main/c/ca-certificates/ca-certificates_20261130ubuntu0.24.04.1_all.deb
printf '%s  %s\n' 6feae1120bdccd6ed2c8895b965f83868e6d9bbe02ea95a37c1546ac86608364 "$ca" | sha256sum --strict --check
image=$(nice -n 19 ionice -c 3 podman build --quiet --jobs 1 --platform linux/amd64 --pull=missing "$work/context")
in_builder() {
    nice -n 19 ionice -c 3 podman run --rm --pull=never --userns=keep-id --cap-drop=ALL \
        --security-opt=no-new-privileges --volume "$work:/work:Z" --workdir /work/tree \
        --env BUILD_JOBS=4 --env PIP_NO_INDEX=1 --env PIP_FIND_LINKS=/usr/share/python-wheels \
        "--network=$1" "$image" nice -n 19 "${@:2}"
}
in_builder none sh packaging/build-release.sh --out /work/out qemu
in_builder none /work/out/qemu-build/pyvenv/bin/meson install -C /work/out/qemu-build \
    --no-rebuild --tags runtime --strip --destdir /work/installed
in_builder none objcopy --strip-all /work/out/virgl/lib/libvirglrenderer.so.1 /work/libvirglrenderer.so.1
if [[ -z $cache ]]; then
    in_builder private sh packaging/build-release.sh --out /work/out library-sources
    cp -a "$work/out/bundled-source/libraries/." "$sources/libraries/"
fi
cp "$work/out/stage/LIBRARIES.txt" "$sources/LIBRARIES.txt"
bash "$recipe/pack-release.sh" "$sources" "$work/installed/usr/local/bin/qemu-system-x86_64" \
    "$work/libvirglrenderer.so.1" "$output"
