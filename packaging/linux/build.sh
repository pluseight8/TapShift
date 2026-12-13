#!/usr/bin/env bash
# Build the display worker first. The desktop embeds its full SHA-256.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $# == 1 && $EUID != 0 && $(uname -m) == x86_64 ]] || {
    echo 'Usage (Linux x86_64, unprivileged) build.sh OUTPUT_DIRECTORY' >&2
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

unset TAPSHIFT_SESSION_SHA256
cargo build --release --no-default-features --locked
hash=$(sha256sum < "$target/release/tapshift")
hash=$(cut -d' ' -f1 <<<"$hash")
install -m 755 "$target/release/tapshift" "$pkg/tapshift-session-$(cut -c1-16 <<<"$hash")"
TAPSHIFT_SESSION_SHA256="$hash" cargo build --release --locked
install -m 755 "$target/release/tapshift" "$pkg/tapshift"
install -m 644 LICENSE README.md packaging/THIRD-PARTY.txt "$pkg/"
(
    cd "$pkg"
    ./tapshift --version
    sha256sum LICENSE README.md THIRD-PARTY.txt tapshift tapshift-session-* > SHA256SUMS
    sha256sum --strict -c SHA256SUMS
)
epoch=$(printenv SOURCE_DATE_EPOCH || git log -1 --format=%ct || printf 0)
archive=TapShift-Linux-x86_64.tar.gz
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" \
    -C "$tmp" -cf - TapShift | gzip -n -9 >"$tmp/$archive"
mv -T -- "$tmp/$archive" "$out/$archive"
(cd "$out" && sha256sum "$archive")
