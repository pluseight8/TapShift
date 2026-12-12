#!/usr/bin/bash
# Administrator entry point for a dedicated Waydroid host. The desktop app
# never elevates privileges, installs a service or stops the stock container.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
cd /
die() { echo "TapShift: $*" >&2; exit 1; }
[[ $EUID == 0 && ( $# == 1 || $# == 2 ) && $1 =~ ^[1-9][0-9]{2,8}$ ]] ||
    die 'usage: start-session.sh desktop-uid [session.XXXXXXXX | --check] (as root)'
desktop_uid=$1
[[ $(id -u "$desktop_uid") == "$desktop_uid" ]] || die 'unknown desktop user'
[[ $(getenforce) == Enforcing ]] || die 'requires SELinux Enforcing'
[[ $(rpm -q --qf '%{VERSION}' waydroid) == 1.6.3 ]] || die 'requires Waydroid 1.6.3'
[[ $(systemctl show waydroid-container.service -p ActiveState --value) == inactive ]] ||
    die 'the stock Waydroid service must already be inactive'
names=$(busctl --system --acquired --list --no-legend)
if grep -E '^id\.waydro\.Container ' <<<"$names" >/dev/null; then
    die 'a Waydroid container is already running'
fi

# Only administrator-provided inputs. Never mount a directory supplied by a
# desktop process over the system installation, even in a private namespace.
base=/var/lib/tapshift-a13
binary=/usr/local/libexec/tapshift/tapshift
if [[ -e $base/bin/tapshift ]]; then
    binary=$base/bin/tapshift
fi
images=/var/lib/waydroid/images
if [[ ! -e $images ]]; then
    images=/usr/share/waydroid-extra/images
fi
trusted() {
    local path=$1
    [[ $(realpath -e "$path") == "$path" ]] || die "unexpected path: $path"
    while [[ -n $path ]]; do
        [[ $(stat -c %u "$path") == 0 ]] && (( (8#$(stat -c %a "$path") & 0022) == 0 )) ||
            die "expected a root-controlled path: $path"
        path=${path%/*}
    done
}
trusted "$base/layer"
trusted "$binary"
trusted "$images/system.img"
trusted "$images/vendor.img"
homes=$(realpath -e /home)
[[ $homes == /home || $homes == /var/home ]] || die 'unsupported home layout'
desktop_home=$(realpath -e "$(getent passwd "$desktop_uid" | cut -d: -f6)")
[[ $desktop_home == "$homes/"* ]] || die 'unsupported user home'
(( (8#$(stat -c %a "$base") & 0011) == 0011 )) || die 'desktop user needs search access to the profile directory'

# The stock unit normally creates these links at boot. Check the complete
# set before doing any work or publishing the first link.
missing=()
for node in binder hwbinder vndbinder; do
    src=/dev/binderfs/$node
    dst=/dev/$node
    [[ -c $src ]] || die "missing binderfs device: $src"
    if [[ -e $dst || -L $dst ]]; then
        [[ $dst -ef $src ]] || die "conflicting Binder device: $dst"
    else
        missing+=("$node")
    fi
done

# Scratch belongs only to this invocation until systemd takes over. Never
# remove a persistent profile or a directory containing user data here.
scratch=
discard_scratch() {
    if [[ $scratch =~ ^/run/tapshift-a13-stage\.[a-zA-Z0-9]{8}$ ]]; then
        rm -rf --one-file-system -- "$scratch"
    fi
}
trap discard_scratch EXIT
if [[ ${2:-} == --check ]]; then
    scratch=$(mktemp -d /run/tapshift-a13-stage.XXXXXXXX)
    "$binary" pc arm64 prepare-waydroid "$images" "$base/layer" "$scratch/work" >/dev/null
    exit 0
fi

# Regenerate the system layer even on resume. Only reuse /data when the
# administrator selected this user's exact previous profile.
if [[ $# == 2 ]]; then
    [[ $2 =~ ^session\.[a-zA-Z0-9]{8}$ ]] || die 'invalid profile name'
    trusted "$base/$2"
    data=$base/$2/user
    [[ -d $data && ! -L $data && $(stat -c %u:%a "$data") == "$desktop_uid:700" ]] ||
        die 'expected a private profile for this desktop user'
fi
runtime=tapshift-waydroid-a13
if [[ -L /etc/tapshift-waydroid-a13 ]]; then
    [[ ${data:-} == "$(readlink /etc/tapshift-waydroid-a13)" ]] || die 'another profile is selected'
    # Keep repeat activations bounded. systemd owns the scratch layer until
    # the container stops. Persistent Android data always stays under /var.
    profile=$(mktemp -d /run/tapshift-a13-stage.XXXXXXXX)
    runtime+=" ${profile#/run/}"
    scratch=$profile
    workspace=TemporaryFileSystem=/var/lib/waydroid:mode=0700,size=192M
else
    profile=$(mktemp -d "$base/session.XXXXXXXX")
    chmod 0711 "$profile"
    workspace=BindPaths=$profile/work:/var/lib/waydroid
fi
if ! "$binary" pc arm64 prepare-waydroid "$images" "$base/layer" "$profile/work" >/dev/null; then
    rmdir "$profile" 2>/dev/null || true
    die 'profile preparation failed'
fi
# On GNOME the first launch otherwise boots all of Android twice to change
# HWC mode. Provide the default on every freshly staged system, including
# resumes. Android loads saved settings and TapShift checks the live value.
desktop=${XDG_CURRENT_DESKTOP:-}
if [[ -z $desktop ]]; then
    display=$(loginctl show-user "$desktop_uid" -p Display --value 2>/dev/null || true)
    if [[ $display =~ ^[a-zA-Z0-9]+$ ]]; then
        desktop=$(loginctl show-session "$display" -p Desktop --value 2>/dev/null || true)
    fi
fi
case ":${desktop,,}:" in
    *:gnome:*|*:gnome-classic:*)
        echo 'persist.waydroid.use_subsurface = false' >>"$profile/work/waydroid.cfg" ;;
esac
if [[ $# == 1 ]]; then
    data=$profile/user
    install -d -o "$desktop_uid" -m 0700 "$data"
fi
work_id=$(stat -c %d:%i "$profile/work")
image_id=$(stat -c %d:%i "$images")
# Waydroid can silently continue with its stock system.img if overlayfs
# failed. Check the actual merged root on every start before Android init.
notice=$profile/work/notice
sed -n 's|  system/|  /var/lib/waydroid/rootfs/system/|p' "$notice/SHA256SUMS" >"$notice/mounted.sha256"
[[ $(wc -l <"$notice/mounted.sha256") == 72 ]] || die 'incomplete system manifest'
echo 'exec /usr/bin/sha256sum --strict --quiet -c /var/lib/waydroid/notice/mounted.sha256' >"$notice/verify.sh"
unit=tapshift-waydroid-a13.service
for node in "${missing[@]}"; do
    ln -sT "/dev/binderfs/$node" "/dev/$node"
done
systemd-run --collect --unit="$unit" --service-type=exec \
    -p WorkingDirectory=/ -p UMask=0022 \
    -p "RuntimeDirectory=$runtime" \
    -p "TemporaryFileSystem=$homes:ro" \
    -p "BindReadOnlyPaths=$images:/etc/waydroid-extra/images" \
    -p "$workspace" \
    -- /usr/bin/bash -euc '
        mountpoint -q /var/lib/waydroid
        test "$(stat -c %d:%i /etc/waydroid-extra/images)" = "$2"
        test -f /etc/waydroid-extra/images/system.img
        test -f /etc/waydroid-extra/images/vendor.img
        test ! -e /var/lib/waydroid/rootfs
        if [[ -n $3 ]]; then
            # Keep waydroid_data_t entirely in the private tmpfs. The
            # service manager cannot unlink it on SELinux Fedora hosts.
            test "$(findmnt -rn -o FSTYPE --mountpoint /var/lib/waydroid)" = tmpfs
            test ! -e /var/lib/waydroid/waydroid.cfg
            test "$(stat -c %d:%i "$3/work")" = "$1"
            mv -t /var/lib/waydroid "$3/work/waydroid.cfg" "$3/work/notice" "$3/work/overlay"
        else
            test "$(stat -c %d:%i /var/lib/waydroid)" = "$1"
        fi
        /usr/sbin/restorecon -RF /var/lib/waydroid
        /usr/bin/waydroid init
        grep -Fxq "images_path = /etc/waydroid-extra/images" /var/lib/waydroid/waydroid.cfg
        grep -Fxq "ro.dalvik.vm.native.bridge=libberberis_arm64.so" /var/lib/waydroid/waydroid_base.prop
        lxc=/var/lib/waydroid/lxc/waydroid/config
        test -f "$lxc"
        echo "lxc.hook.pre-start = /usr/bin/bash /var/lib/waydroid/notice/verify.sh" >>"$lxc"
        exec /usr/bin/waydroid container start
    ' tapshift-a13 "$work_id" "$image_id" "$scratch"
trap - EXIT

pid=$(systemctl show "$unit" -p MainPID --value)
for ((i=0;i<150;i++)); do
    systemctl is-active --quiet "$unit" || break
    if [[ $pid != 0 ]] && busctl --system --acquired --list --no-legend |
            awk -v pid="$pid" '$1=="id.waydro.Container" && $2==pid {found=1} END {exit !found}'; then
        # Publish only after the actual container service owns its bus name.
        if ln -sT "$data" /run/tapshift-waydroid-a13/data; then
            # A cancelled desktop operation may already have closed the socket.
            if [[ -z $scratch ]]; then printf 'XDG_DATA_HOME=%s\n' "$data"; fi
            exit 0
        fi
        break
    fi
    sleep .2
done
if [[ $pid != 0 && $(systemctl show "$unit" -p MainPID --value) == "$pid" ]]; then
    systemctl stop "$unit"
fi
die "startup failed, inspect journalctl -u $unit"
