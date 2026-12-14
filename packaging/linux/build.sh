#!/usr/bin/env bash
# Build the display worker first. The desktop embeds its full SHA-256.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ ( $# == 1 || ( $# == 2 && $2 == --with-waydroid ) ||
   ( $# == 4 && $2 == --with-local-arm64 && $3 == /* && $4 == /* ) ) &&
   $EUID != 0 && $(uname -m) == x86_64 ]] || {
    echo 'Usage: build.sh OUTPUT_DIRECTORY [--with-waydroid | --with-local-arm64 IMAGES LAYER]' >&2
    exit 2
}
umask 022
mkdir -p -- "$1"
out=$(realpath -e -- "$1")
tmp=$(mktemp -d -- "$out/.package.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
pkg="$tmp/TapShift"
mkdir -m 755 "$pkg"
target=$(cargo metadata --no-deps --format-version 1 --locked |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')

unset TAPSHIFT_SESSION_SHA256 TAPSHIFT_LOCAL_SHA256
local_file=
epoch=$(printenv SOURCE_DATE_EPOCH || git log -1 --format=%ct || printf 0)
archive=TapShift-Linux-x86_64.tar.gz
cargo build --release --no-default-features --locked
hash=$(sha256sum < "$target/release/tapshift")
hash=$(cut -d' ' -f1 <<<"$hash")
worker=tapshift-session-${hash:0:16}
install -m 755 "$target/release/tapshift" "$pkg/$worker"
install -m 644 LICENSE README.md packaging/THIRD-PARTY.txt "$pkg/"
files=(LICENSE README.md THIRD-PARTY.txt tapshift "$worker")
if [[ $# != 1 ]]; then
    # Build only our two fixed Android entry points. Never include a key,
    # test activity, Android image or third-party application.
    tools/waydroid-launch/build.sh "$tmp/pair"
    mkdir -m 755 "$pkg/waydroid"
    install -m 644 "$tmp/pair/"{actions,TapShiftPlay.apk,TapShiftGame.apk} \
        tools/a13-art/{start-session.sh,register-session.sh} "$pkg/waydroid/"
    components=(waydroid/{start-session.sh,register-session.sh,actions,TapShiftPlay.apk,TapShiftGame.apk})
    (cd "$pkg" && sha256sum "$worker" "${components[@]}") > "$tmp/components"
    actions=$(sha256sum <"$pkg/waydroid/actions" | cut -d' ' -f1)
    sed -e "s/@WORKER@/${hash:0:16}/" -e "s/@ACTIONS@/$actions/" \
        -e "/^@FILES@\$/r $tmp/components" -e '/^@FILES@$/d' \
        packaging/linux/setup.sh > "$pkg/waydroid/setup"
    chmod 755 "$pkg/waydroid/setup"
    "$pkg/waydroid/setup" --check
    files+=(waydroid/setup "${components[@]}")
fi
if [[ ${2:-} == --with-local-arm64 ]]; then
    # Private build for this installation only. Produce a new tree using
    # the runtime's pinned allow-list. Neither input directory is archived.
    "$pkg/$worker" pc arm64 prepare-waydroid "$3" "$4" "$tmp/pinned"
    mv -T "$tmp/pinned/notice" "$tmp/layer"
    mv -T "$tmp/pinned/overlay/system" "$tmp/layer/system"
    (cd "$tmp/layer" && sha256sum --strict --quiet -c SHA256SUMS)
    tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" \
        -cf - -C "$pkg" "$worker" waydroid -C "$tmp" layer | gzip -n -6 > "$tmp/local.tar.gz"
    [[ $(stat -c %s "$tmp/local.tar.gz") -le 33554432 ]]
    TAPSHIFT_LOCAL_SHA256=$(sha256sum <"$tmp/local.tar.gz" | cut -d' ' -f1)
    export TAPSHIFT_LOCAL_SHA256
    local_file=Android-${TAPSHIFT_LOCAL_SHA256:0:16}.tar.gz
    install -m600 "$tmp/local.tar.gz" "$pkg/$local_file"
    files+=("$local_file")
    archive=TapShift-Linux-x86_64-local.tar.gz
fi
TAPSHIFT_SESSION_SHA256="$hash" cargo build --release --locked
install -m 755 "$target/release/tapshift" "$pkg/tapshift"
(
    cd "$pkg"
    ./tapshift --version
    sha256sum "${files[@]}" > SHA256SUMS
    sha256sum --strict -c SHA256SUMS
)
if [[ -n ${local_file:-} ]]; then umask 077; fi
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" \
    -C "$tmp" -cf - TapShift | gzip -n -9 >"$tmp/$archive"
mv -T -- "$tmp/$archive" "$out/$archive"
(cd "$out" && sha256sum "$archive")
