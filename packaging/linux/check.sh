#!/usr/bin/env bash
# No session bus, display, device access or user profile is needed.
set -euo pipefail
[[ $# == 1 && $EUID != 0 ]]
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME=$tmp XDG_DATA_HOME="$tmp/test data" XDG_CONFIG_HOME=$tmp/settings
tar --no-same-owner -C "$tmp" -xzf "$1"
cd "$tmp/TapShift"
sha256sum --strict -c SHA256SUMS
./tapshift --version
worker=(tapshift-session-*)
[[ $("./$worker" --version) == "$(./tapshift --version)" ]]
if readelf -d "./$worker" | grep -Eq 'NEEDED.*(gtk|adwaita)'; then
    echo 'Unexpected GUI dependency in Android service' >&2
    exit 1
fi
desktop="$XDG_DATA_HOME/applications/io.github.pluseight8.TapShift.desktop"
mkdir -m 700 -p "$(dirname "$desktop")"
printf '[Desktop Entry]\nType=Application\nName=Private\nExec=/usr/bin/false\n' >"$desktop"
cp -- "$desktop" original
if ./tapshift install 2>/dev/null; then exit 1; fi
cmp "$desktop" original
./tapshift install --replace
desktop-file-validate "$desktop"
cp -- "$desktop" installed
./tapshift install
cmp "$desktop" installed
dir="$XDG_DATA_HOME/TapShift/desktop/$(sed -n 's/^X-TapShift-Revision=//p' "$desktop")"
(cd "$dir" && sha256sum --strict -c SHA256SUMS)
cmp -- "$dir/tapshift" tapshift
cmp -- "$dir/$worker" "$worker"
"$dir/tapshift" rollback
cmp "$desktop" original
unlink "$desktop"
./tapshift install
"$dir/tapshift" rollback
test ! -e "$desktop"
printf '\0' >> "$worker"
if ./tapshift install 2>/dev/null; then exit 1; fi
test ! -e "$desktop"
test ! -e "$XDG_CONFIG_HOME"
