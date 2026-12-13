#!/usr/bin/bash
# Administrator entry point for a dedicated Waydroid host. The desktop app
# never elevates privileges, installs a service or stops the stock container.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
cd /
die() { echo "TapShift: $*" >&2; exit 1; }
[[ $EUID == 0 ]] || die 'administrator required'

# Both registration and cold starts use this selector. The working directory
# is fixed to / above. Neither the socket nor callers supply paths.
waydroid_inputs() {
    /usr/bin/python3 -I -S -B - <<'PY'
import configparser
import os
from pathlib import Path
import re
import stat

locations = ('/var/lib/waydroid/images', '/etc/waydroid-extra/images',
             '/usr/share/waydroid-extra/images')
files = ('system.img', 'vendor.img')

def trusted_file(name):
    path = Path('.')
    for part in Path(name.removeprefix('/')).parts:
        path /= part
        meta = path.lstat()
        if (meta.st_uid != os.geteuid() or meta.st_mode & 0o022
                or stat.S_ISLNK(meta.st_mode)):
            raise SystemExit(f'TapShift: expected a root-controlled path: /{path}')
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f'TapShift: expected a regular file: /{path}')
    return path

try:
    config = configparser.ConfigParser(interpolation=None)
    with trusted_file('/var/lib/waydroid/waydroid.cfg').open(encoding='utf-8') as source:
        config.read_file(source)
    if {'images_path', 'drm_device'} & config.defaults().keys():
        raise SystemExit('TapShift: ambiguous Waydroid defaults')
    # Match the initialized Waydroid 1.6.3 configuration. The search for
    # preinstalled images in other directories only happens during init.
    section = config['waydroid']
    chosen = section.get('images_path', locations[0])
    if chosen not in locations:
        raise SystemExit('TapShift: unsupported Waydroid images_path')
    for filename in files:
        trusted_file(f'{chosen}/{filename}')
    # Carry over the administrator's GPU selection on hybrid systems.
    # Never copy arbitrary paths or Android properties into the profile.
    node = section.get('drm_device', '')
    if node:
        if not re.fullmatch(r'/dev/dri/renderD[1-9][0-9]{2,3}', node):
            raise SystemExit('TapShift: expected a direct DRM render node')
        device = Path(node)
        meta = device.lstat()
        drm = Path('/sys/class/drm') / device.name
        devno = f'{os.major(meta.st_rdev)}:{os.minor(meta.st_rdev)}'
        if (not stat.S_ISCHR(meta.st_mode) or drm.joinpath('dev').read_text().strip() != devno
                or 'DRIVER=nvidia' in drm.joinpath('device/uevent').read_text().splitlines()):
            raise SystemExit('TapShift: unsupported Waydroid render node')
    print(chosen + (' ' + node if node else ''))
except (configparser.Error, KeyError, OSError, UnicodeError):
    raise SystemExit('TapShift: check Waydroid configuration, images and render node')
PY
}
inputs=$(waydroid_inputs)
read -r images drm_device <<<"$inputs"
if [[ $# == 1 && $1 == --images ]]; then
    echo "$images"
    exit 0
fi

[[ ( $# == 1 || $# == 2 ) && $1 =~ ^[1-9][0-9]{2,8}$ ]] ||
    die 'usage: start-session.sh desktop-uid [session.XXXXXXXX | --check] (as root)'
desktop_uid=$1
[[ $(id -u "$desktop_uid") == "$desktop_uid" ]] || die 'unknown desktop user'

# The pinned HWC and InputReader pass independent wl_touch contacts, but
# the vendor image declares a single-touch screen on every host. Require
# one active built-in panel, an actual direct I2C multi-touch controller
# and a touch seat on the correct Wayland socket. No event stream is read.
direct_panel() {
    /usr/bin/python3 -I -S -B - <<'PY'
import fcntl
import os
from pathlib import Path
import stat
import struct
import sys

def internal_panel():
    active = [p for p in Path('/sys/class/drm').glob('card*-*/enabled')
              if p.read_text().strip() == 'enabled']
    return len(active) == 1 and '-eDP-' in active[0].parent.name

def direct(device):
    def bits(key):
        return int((device / key).read_text().strip(), 16)
    if bits('id/bustype') != 0x18 or not bits('properties') & 2:
        return False
    if (device / 'device/driver').resolve().name != 'hid-multitouch':
        return False
    axes = bits('capabilities/abs')
    # ABS_MT_SLOT, POSITION_X, POSITION_Y and TRACKING_ID, protocol B.
    return all(axes & (1 << n) for n in (0x2f, 0x35, 0x36, 0x39))

def slots(event):
    fd = os.open('/dev/input/' + event.name,
                 os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_NOCTTY)
    try:
        meta = os.fstat(fd)
        if not stat.S_ISCHR(meta.st_mode) or meta.st_rdev != os.makedev(
                *map(int, (event / 'dev').read_text().split(':'))):
            return 0
        # EVIOCGABS(ABS_MT_SLOT) on x86-64. Ignore the current slot.
        info = fcntl.ioctl(fd, 0x8018456f, bytes(24))
        low, high = struct.unpack_from('=ii', info, 4)
        return high + 1 if low == 0 else 0
    finally:
        os.close(fd)

try:
    if not internal_panel():
        sys.exit(1)
    screens = [ev for dev in Path('/sys/class/input').glob('input*')
               if direct(dev) for ev in dev.glob('event*')]
    sys.exit(0 if len(screens) == 1 and slots(screens[0]) >= 2 else 1)
except (OSError, ValueError):
    sys.exit(1)
PY
}

touch_seat() {
    # GTK connects to the desktop only as its owner, without a window.
    # The optional check returns a status only. No desktop data enters
    # the root-owned config. Unknown layouts keep the vendor default.
    local runtime=/run/user/$desktop_uid
    [[ -S $runtime/wayland-0 && ! -L $runtime/wayland-0 ]] || return 1
    [[ $(stat -c %u "$runtime/wayland-0") == "$desktop_uid" ]] || return 1
    timeout -k 1 4 setpriv --reuid="$desktop_uid" --regid="$(id -g "$desktop_uid")" \
        --clear-groups --no-new-privs -- env -i PATH=/usr/bin HOME=/nonexistent \
        GDK_BACKEND=wayland WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR="$runtime" \
        GTK_A11Y=none GSETTINGS_BACKEND=memory /usr/bin/python3 -I -B - >/dev/null 2>&1 <<'PY'
import sys
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import Gtk, Gdk
if not Gtk.init_check():
    sys.exit(1)
d = Gdk.Display.get_default()
monitors = d.get_monitors()
sys.exit(0 if d.get_name() == 'wayland-0' and monitors.get_n_items() == 1
         and monitors.get_item(0).get_connector().startswith('eDP-')
         and d.get_default_seat().get_capabilities() & Gdk.SeatCapabilities.TOUCH else 1)
PY
}

stage_direct_touch() {
    local work=$1 relay=$2 path=vendor/etc/permissions/tapshift-touch.xml
    [[ $relay =~ ^tapshift-input-[0-9a-f]{10}$ ]] || return 1
    install -d -m755 "$work/overlay/vendor/etc" "$work/overlay/vendor/etc/permissions"
    cat >"$work/overlay/$path" <<'XML'
<permissions>
    <feature name="android.hardware.touchscreen.multitouch" />
    <feature name="android.hardware.touchscreen.multitouch.distinct" />
</permissions>
XML
    chmod 0644 "$work/overlay/$path"
    local digest
    digest=$(sha256sum <"$work/overlay/$path")
    printf '%s  /var/lib/waydroid/rootfs/%s\n' "${digest%% *}" "$path" >>"$work/notice/mounted.sha256"
    # Reserve one relay for this launch. Recheck the upstream seat and
    # panel on every LXC start, including a restart of a mounted profile.
    # No path or command is supplied by the desktop.
    {
        printf 'set -eu\nexport PATH=/usr/sbin:/usr/bin\ndesktop_uid=%s\n' "$desktop_uid"
        declare -f direct_panel touch_seat
        printf 'direct_panel || exit 1\ntouch_seat || exit 1\n'
        printf 'grep -Fxq "lxc.mount.entry = /run/user/%s/%s/w run/xdg/wayland-0 none rbind,create=file 0 0" /var/lib/waydroid/lxc/waydroid/config_session || exit 1\n' \
            "$desktop_uid" "$relay"
    } >>"$work/notice/verify.sh"
}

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

# Fixed Android entry points. The administrator supplies the trusted
# pair with the release, never through an activation request or Android /data.
launchers=$base/bin/launchers
launch_id=
stage_launchers() {
    local work=$1 source=$launchers name file path expected actual
    local -a meta
    [[ -d $source && ! -L $source ]] || die 'missing TapShift Play and Game entry points'
    trusted "$source/actions"
    [[ -f $source/actions && $(stat -c %s "$source/actions") == 195 ]] ||
        die 'invalid launcher manifest'
    mapfile -t meta <"$source/actions"
    [[ ${#meta[@]} == 3 ]] || die 'invalid launcher count'
    for expected in "${meta[@]}"; do
        [[ $expected =~ ^[0-9a-f]{64}$ ]] || die 'invalid launcher digest'
    done
    local index=1
    for name in TapShiftPlay TapShiftGame; do
        file=$source/$name.apk
        trusted "$file"
        [[ -f $file && $(stat -c %s "$file") -le 1048576 ]] || die 'invalid Android launcher'
        path=system/app/$name/$name.apk
        install -d -m755 "$work/overlay/system/app" "$work/overlay/system/app/$name"
        install -m644 "$file" "$work/overlay/$path"
        actual=$(sha256sum <"$work/overlay/$path")
        [[ ${actual%% *} == "${meta[index]}" ]] || die 'launcher checksum mismatch'
        printf '%s  /var/lib/waydroid/rootfs/%s\n' "${meta[index++]}" "$path" >>"$work/notice/mounted.sha256"
    done
    launch_id=${meta[0]}
}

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
    stage_launchers "$scratch/work"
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
if [[ -n $drm_device ]]; then
    sed -i "/^\[waydroid\]$/a drm_device = $drm_device" "$profile/work/waydroid.cfg"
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
stage_launchers "$profile/work"
panel=
if direct_panel && touch_seat; then
    panel=tapshift-input-$(/usr/bin/python3 -I -S -B -c 'from secrets import token_hex; print(token_hex(5))')
    stage_direct_touch "$profile/work" "$panel"
    echo 'TapShift: confirmed a direct multi-touch panel and Wayland touch seat' >&2
fi
echo 'exec /usr/bin/sha256sum --strict --quiet -c /var/lib/waydroid/notice/mounted.sha256' >>"$notice/verify.sh"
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
        if [[ -n $4 ]]; then
            grep -Fxq "gralloc.gbm.device=$4" /var/lib/waydroid/waydroid_base.prop
            grep -Fxq "ro.hardware.egl=mesa" /var/lib/waydroid/waydroid_base.prop
        fi
        lxc=/var/lib/waydroid/lxc/waydroid/config
        test -f "$lxc"
        echo "lxc.hook.pre-start = /usr/bin/bash /var/lib/waydroid/notice/verify.sh" >>"$lxc"
        exec /usr/bin/waydroid container start
    ' tapshift-a13 "$work_id" "$image_id" "$scratch" "$drm_device"
trap - EXIT

pid=$(systemctl show "$unit" -p MainPID --value)
for ((i=0;i<150;i++)); do
    systemctl is-active --quiet "$unit" || break
    if [[ $pid != 0 ]] && busctl --system --acquired --list --no-legend |
            awk -v pid="$pid" '$1=="id.waydro.Container" && $2==pid {found=1} END {exit !found}'; then
        # Publish only after the actual container service owns its bus name.
        (set -C; printf '%s\n' "$launch_id" >/run/tapshift-waydroid-a13/actions)
        chmod 0444 /run/tapshift-waydroid-a13/actions
        if [[ -n $panel ]]; then
            (set -C; printf '%s\n' "$panel" >/run/tapshift-waydroid-a13/panel)
            chmod 0444 /run/tapshift-waydroid-a13/panel
        fi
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
