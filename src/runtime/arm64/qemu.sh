# shellcheck shell=bash
# qemu.rs supplies the shebang and a read-only secure flag.
set -eu

qemu="${0%/*}/qemu-system-x86_64"

guesthouse_probe() {
    [[ $# == 1 && ( $1 == --version || $1 == -version ) ]] ||
    [[ $# == 2 && $1 == -device && ( $2 == help || $2 == gpupv-render,help ) ]] ||
    [[ $# == 7 && $1 == -nodefaults && $2 == -machine && $3 == none &&
        $4 == -display && $5 == none && $6 == -netdev && $7 == user,id=probe,host-loopback=ask ]]
}

# Check the original Guesthouse 0.19.1 Android argument pairs before rewriting
# anything. An unrecognised layout must not fall through to a regular VM.
secure_android() {
    local machine=0 code=0 vars=0 console=0 file
    while (( $# >= 2 )); do
        [[ -n $2 && $2 != -* ]] || return 1
        case "$1" in
            -machine)
                [[ $machine == 0 && $2 == q35,accel=kvm ]] || return 1
                machine=1 ;;
            -drive)
                case "$2" in
                    if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd)
                        [[ $code == 0 ]] || return 1
                        code=1 ;;
                    if=pflash,format=raw,unit=1,file=/*/OVMF_VARS.fd)
                        # QEMU escapes literal commas in paths by doubling them.
                        file=${2#*file=}
                        [[ $vars == 0 && ${file//,,/} != *,* ]] || return 1
                        vars=1 ;;
                    *) return 1 ;;
                esac ;;
            -device)
                if [[ $2 == virtconsole,chardev=android-shell ]]; then
                    [[ $console == 0 ]] || return 1
                    console=1
                fi ;;
            -global) [[ $2 == virtio-vga-gl.* ]] || return 1 ;;
            -name|-L|-cpu|-smp|-m|-smbios|-blockdev|-nic|-netdev|-vga|-display|-audiodev|\
            -chardev|-mon|-qmp|-pidfile|-add-fd|-serial|-D|-sandbox) ;;
            *) return 1 ;;
        esac
        shift 2
    done
    [[ $# == 0 && "$machine:$code:$vars:$console" == 1:1:1:1 ]]
}

if (( secure )); then
    if guesthouse_probe "$@"; then
        exec -a "$0" "$qemu" "$@"
    fi
    if ! secure_android "$@"; then
        echo "Secure Boot requires Guesthouse Android with q35/KVM and Fedora raw OVMF code and variables." >&2
        exit 1
    fi
fi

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
    # Venus needs the server staged with this QEMU. The fallback in
    # libvirglrenderer is an absolute build path outside the runtime.
    export RENDER_SERVER_EXEC_PATH="${0%/*}/virgl_render_server"
    if [[ ! -x "$RENDER_SERVER_EXEC_PATH" ]]; then
        echo "Missing virgl_render_server in the TapShift QEMU package." >&2
        exit 1
    fi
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
        if (( secure )); then
            # Re-enter through TapShift for each verified boot. A rejected
            # vbmeta or corrupted block can request an immediate guest reset.
            set -- "$@" -action reboot=shutdown -global driver=cfi.pflash01,property=secure,value=on
        fi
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
        if (( secure )); then
            set -- "$@" q35,smm=on -accel kvm,honor-guest-pat=auto
        else
            set -- "$@" q35 -accel kvm,honor-guest-pat=auto
        fi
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
