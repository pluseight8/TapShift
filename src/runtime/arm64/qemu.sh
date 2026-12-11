#!/bin/bash
set -eu

qemu="${0%/*}/qemu-system-x86_64"

select_android_gl() {
    local node=$1 icd=/usr/share/vulkan/icd.d/intel_icd.x86_64.json
    local pci="/sys/class/drm/${node##*/}/device" vendor device
    # Mesa 26.3.1 Iris can crash while allocating a binder for a new EGL context.
    if [[ -c "$node" && -r /usr/lib64/libgallium-26.3.1.so && -r /usr/lib64/dri/zink_dri.so &&
          -r "$icd" && "$pci/driver" -ef /sys/bus/pci/drivers/xe ]] &&
        read -r vendor < "$pci/vendor" && read -r device < "$pci/device" &&
        [[ "$vendor:$device" = 0x8086:0xb080 ]]; then
        export MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink mesa_glthread=false
        export VK_DRIVER_FILES="$icd"
        export VIRGL_ARC_LINEAR_NV12=1
    fi
}

# Guesthouse identifies its VM by the configured executable's argv[0].
launch() {
    android=0
    for argument do
        if [ "$argument" = virtconsole,chardev=android-shell ]; then
            android=1
            break
        fi
    done
    if [ "$android" -eq 1 ]; then
        # VirGL and Venus need shareable GBM buffers for Android window surfaces.
        export VIRGL_GBM_LAYOUT_ENABLE=1
        # Route QMP touch events to the Android display independently of the USB tablet.
        original_count=$#
        previous=
        touch=0
        rendernode=
        while [ "$original_count" -gt 0 ]; do
            argument=$1
            shift
            original_count=$((original_count - 1))
            if [ "$previous" = -vga ] && [ "$argument" = virtio ]; then
                set -- "$@" none
                touch=1
            elif [ "$previous" = -device ] && [[ "$argument" == virtio-sound-pci,audiodev=*,streams=2 ]]; then
                # QEMU exposes capture with two streams. A single stream is playback only.
                set -- "$@" "${argument%,streams=2},streams=1"
            else
                set -- "$@" "$argument"
            fi
            if [[ "$previous" = -display && "$argument" =~ (^|,)rendernode=(/dev/dri/renderD[0-9]+)(,|$) ]]; then
                rendernode=${BASH_REMATCH[2]}
            fi
            previous=$argument
        done
        if [ -n "$rendernode" ]; then
            select_android_gl "$rendernode"
        fi
        if [ "$touch" -eq 1 ]; then
            # Keep the display ahead of the disks. Android labels the early
            # PCI slots as GPU devices, including the slot after its NIC.
            set -- -device virtio-vga-gl,id=tapshift-display "$@" \
                -device virtio-multitouch-pci,id=tapshift-touch,display=tapshift-display,head=0
        fi
    fi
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
