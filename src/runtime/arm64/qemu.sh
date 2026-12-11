#!/bin/bash
set -eu

qemu="${0%/*}/qemu-system-x86_64"

# Guesthouse identifies its VM by the configured executable's argv[0].
launch() {
    if [ -f "${0%/*}/fixed-refresh-120" ]; then
        set -- "$@" \
            -global virtio-vga-gl.xres=1920 \
            -global virtio-vga-gl.yres=1080 \
            -global virtio-vga-gl.fixed-refresh-rate=120000
    fi
    exec -a "$0" "$qemu" "$@"
}

for argument do
    case "$argument" in
        -accel|-accel=*) launch "$@" ;;
    esac
done

# Rotate the original arguments through the positional parameters, retaining
# spaces and other literal bytes in each word. Guesthouse 0.19.1 supplies KVM
# through the machine option, so put the PAT property on the accelerator.
remaining=$#
machine=0
while [ "$remaining" -gt 0 ]; do
    argument=$1
    shift
    remaining=$((remaining - 1))
    if [ "$machine" -eq 1 ] && [ "$argument" = q35,accel=kvm ]; then
        set -- "$@" q35 -accel kvm,honor-guest-pat=auto
    else
        set -- "$@" "$argument"
    fi
    if [ "$argument" = -machine ]; then
        machine=1
    else
        machine=0
    fi
done

launch "$@"
