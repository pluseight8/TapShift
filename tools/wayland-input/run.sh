#!/usr/bin/env bash
# A private Wayland compositor and a local gesture receiver. Never use a
# desktop session bus, display, input node, Android guest or game client.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
[[ $EUID != 0 ]] || { echo "Run this check as an ordinary user." >&2; exit 1; }
for tool in cargo bwrap dbus-run-session mutter busctl python3 timeout; do
    command -v "$tool" >/dev/null
done
target=$PWD/target/wayland-fixture
unset TAPSHIFT_SESSION_SHA256
if [[ $# == 1 && $1 == --gpu ]]; then
    # One Intel render node. No DRM master, physical monitor or input seat.
    command -v vkcube >/dev/null
    node=/dev/dri/renderD128
    icd=/usr/share/vulkan/icd.d/intel_icd.x86_64.json
    [[ -c $node && -r $icd && $(cat /sys/class/drm/renderD128/device/vendor) == 0x8086 ]]
    dev=$(cat /sys/class/drm/renderD128/dev)
    [[ $dev =~ ^226:[0-9]+$ ]]
    gpu=(--ro-bind /sys /sys --dev-bind "$node" "$node"
         --ro-bind "/run/udev/data/c$dev" "/run/udev/data/c$dev"
         --setenv VK_DRIVER_FILES "$icd" --setenv SUITE presentation)
    cargo build --locked --no-default-features --release --target-dir "$target"
    worker=$target/release/tapshift
elif [[ $# == 0 ]]; then
    # No override in the product. Give a private build exactly one test surface.
    build=$(mktemp -d)
    trap 'rm -rf -- "$build"' EXIT
    cp -R Cargo.toml Cargo.lock rust-toolchain.toml build.rs src "$build"
    seat=$build/src/linux/relay/seat.rs
    [[ $(grep -c '^const GAME: &str = "waydroid.com.supercell.brawlstars";$' "$seat") == 1 ]]
    sed -i 's/^const GAME: .*/const GAME: \&str = "waydroid.io.github.pluseight8.qatouch";/' "$seat"
    cargo build --locked --no-default-features --manifest-path "$build/Cargo.toml" --target-dir "$target"
    worker=$target/debug/tapshift
    gpu=(--setenv LIBGL_ALWAYS_SOFTWARE true --setenv SUITE check)
else
    echo 'Usage: run.sh [--gpu]' >&2
    exit 2
fi

# No inherited environment, network, home, session sockets or writable
# host files. Timeout also reaps the private namespace on failure.
bwrap --new-session --unshare-all --die-with-parent --clearenv \
    --hostname tapshift-input-fixture --ro-bind /usr /usr \
    --symlink usr/bin /bin --symlink usr/lib64 /lib64 --symlink usr/lib /lib \
    --ro-bind /etc /etc --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run \
    --perms 0700 --dir "/run/user/$EUID" --dir /var/cache/fontconfig \
    --tmpfs /usr/share/dbus-1/services --dir /var/tmp \
    --ro-bind "$worker" /worker --ro-bind "$PWD/tools/wayland-input" /suite \
    --setenv XDG_RUNTIME_DIR "/run/user/$EUID" --setenv HOME /tmp/tester \
    --setenv PATH /usr/bin --setenv GTK_A11Y none --setenv GSETTINGS_BACKEND memory \
    --setenv GDK_BACKEND wayland --setenv GSK_RENDERER cairo --setenv GDK_DISABLE gl,vulkan \
    "${gpu[@]}" --setenv LP_NUM_THREADS 2 \
    --setenv LC_ALL C.UTF-8 --setenv WAYLAND_DISPLAY wayland-0 --chdir /tmp \
    timeout -k 2 65s dbus-run-session -- bash -es <<'PRIVATE'
set -eu
umask 077
test "$(hostname -s)" = tapshift-input-fixture
test ! -S "$XDG_RUNTIME_DIR/wayland-0"
test ! -d /dev/input
mkdir "$HOME"
plugins=(/usr/lib64/mutter-*/plugins/libdefault.so)
test -f "${plugins[0]}"
/usr/bin/mutter --headless --wayland --no-x11 --virtual-monitor=1280x800@120 \
    --wayland-display=wayland-0 --mutter-plugin="${plugins[0]}" >mutter.log 2>&1 &
export COMPOSITOR_PID=$!
trap 'kill "$COMPOSITOR_PID" 2>/dev/null || true' EXIT
for n in {1..100}; do
    if test -S "$XDG_RUNTIME_DIR/wayland-0" &&
        busctl --user status org.gnome.Mutter.RemoteDesktop >/dev/null 2>&1; then
        break
    fi
    if ! kill -0 "$COMPOSITOR_PID" 2>/dev/null; then tail -20 mutter.log; exit 1; fi
    sleep .05
done
test -S "$XDG_RUNTIME_DIR/wayland-0"
python3 -I -B "/suite/$SUITE.py"
PRIVATE
