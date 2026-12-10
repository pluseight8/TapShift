#!/usr/bin/env bash
set -euo pipefail

# This script administers the QEMU guest created from the matching cloud-init seed.
lab_id=$1
phase=$2
[[ "$lab_id" =~ ^tapshift-lab-[0-9a-f]{12}$ ]]
[[ "$(cat /etc/tapshift-lab-id)" == "$lab_id" ]]
cd "$HOME/lab"
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
export WAYLAND_DISPLAY=tapshift-lab

android() {
    sudo -n lxc-attach -P /var/lib/waydroid/lxc -n waydroid -- "$@"
}

case "$phase" in
    setup)
        cloud_init_status=0
        cloud-init status --wait --long || cloud_init_status=$?
        # Cloud-init also returns 2 for completed provisioning with recoverable warnings.
        [[ "$cloud_init_status" == 0 || "$cloud_init_status" == 2 ]]
        sudo -n dnf5 -y install waydroid weston pipewire pipewire-pulseaudio mesa-vulkan-drivers gcc vulkan-headers
        sudo -n python3 - <<'PY'
import configparser
from pathlib import Path
import zipfile

root = Path('/var/lib/waydroid')
images = Path('/etc/waydroid-extra/images')
images.mkdir(parents=True, exist_ok=True)
for kind in ('system', 'vendor'):
    with zipfile.ZipFile(kind + '.zip') as archive:
        archive.extract(kind + '.img', images)
config = configparser.ConfigParser()
config['waydroid'] = {}
config['properties'] = {
    'ro.hardware.gralloc': 'gbm',
    'ro.hardware.egl': 'mesa',
    'ro.hardware.vulkan': 'virtio',
}
with (root / 'waydroid.cfg').open('w') as stream:
    config.write(stream)
PY
        sudo -n waydroid --details-to-stdout init -s VANILLA
        sudo -n systemctl start waydroid-container.service
        ;;
    start)
        if [[ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]]; then
            nohup weston --backend=headless --renderer=pixman --width=1280 --height=800 \
                --socket="$WAYLAND_DISPLAY" --refresh-rate=120000 --idle-time=0 >weston.log 2>&1 </dev/null &
        fi
        if [[ ! -S "$XDG_RUNTIME_DIR/pipewire-0" ]]; then
            nohup pipewire >pipewire.log 2>&1 </dev/null &
        fi
        if [[ ! -S "$XDG_RUNTIME_DIR/pulse/native" ]]; then
            nohup pipewire-pulse >pulse.log 2>&1 </dev/null &
        fi
        for ((attempt=0; attempt<50; attempt++)); do
            if [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" && -S "$XDG_RUNTIME_DIR/pulse/native" ]]; then
                break
            fi
            sleep 0.2
        done
        [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" && -S "$XDG_RUNTIME_DIR/pulse/native" ]]
        if [[ "${3:-}" == tapshift ]]; then
            waydroid status | grep -Eq '^Session:[[:space:]]+STOPPED$'
            ./tapshift pc start
        else
            nohup waydroid session start >session.log 2>&1 </dev/null &
        fi
        for ((attempt=0; attempt<90; attempt++)); do
            if [[ "$(android /system/bin/getprop sys.boot_completed 2>/dev/null || true)" == 1 ]]; then
                waydroid status
                exit 0
            fi
            sleep 1
        done
        if [[ -f session.log ]]; then
            cat session.log >&2
        fi
        exit 1
        ;;
    probe)
        build_dir=$(mktemp -d "$PWD/probe.XXXXXXXX")
        trap 'rm -rf -- "$build_dir"' EXIT
        # lxc-attach can change the owner of its terminal file descriptors.
        # Forward bytes over a pipe so the Fedora user owns the compiler input.
        android /system/bin/cat /system/lib64/libvulkan.so | cat >"$build_dir/libvulkan.so"
        if ! gcc -Wall -Wextra -Werror -fPIE -pie -fno-stack-protector -fno-builtin -O2 -nostdlib \
            -Wl,--dynamic-linker=/system/bin/linker64,--allow-shlib-undefined \
            -o "$build_dir/vk-probe" vk_probe.c "$build_dir/libvulkan.so"; then
            findmnt -T "$build_dir" >&2
            ls -ldZ "$build_dir" "$build_dir/libvulkan.so" >&2
            exit 1
        fi
        cat "$build_dir/vk-probe" | android /system/bin/sh -c '
            set -e
            probe=/data/local/tmp/tapshift-vk-probe
            trap "rm -f \"$probe\"" EXIT
            cat >"$probe"
            chmod 755 "$probe"
            "$probe"
        '
        ;;
    tapshift)
        ./tapshift doctor
        result=0
        message=$(./tapshift launch 2>&1) || result=$?
        printf '%s\n' "$message"
        [[ "$result" == 1 && "$message" == *'В этой среде Waydroid нет запускаемого Google Play.'* ]]
        ;;
    logs)
        for name in weston.log pipewire.log pulse.log session.log; do
            if [[ -f "$name" ]]; then
                printf '\n%s\n' "$name"
                cat "$name"
            fi
        done
        if [[ -f /var/lib/waydroid/waydroid.log ]]; then
            sudo -n tail -n 100 /var/lib/waydroid/waydroid.log
        fi
        ;;
    stop)
        timeout 5 waydroid session stop || true
        exec sudo -n systemctl poweroff
        ;;
    *)
        exit 2
        ;;
esac
