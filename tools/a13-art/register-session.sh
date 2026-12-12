#!/usr/bin/bash
# Optional admin setup on a dedicated, pre-provisioned Waydroid host.
# The socket has one fixed operation and does not accept any command input.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
cd /
die() { echo "TapShift: $*" >&2; exit 1; }
[[ $EUID == 0 ]] || die 'administrator required'
base=/var/lib/tapshift-a13
selected=/etc/tapshift-waydroid-a13
units=/etc/systemd/system
socket=tapshift-waydroid-a13-start.socket
handler=tapshift-waydroid-a13-start@.service
dropin=$units/waydroid-container.service.d/80-tapshift-a13.conf
[[ -d $base && $(realpath -e "$base") == "$base" && $(stat -c %u "$base") == 0 ]] &&
    (( (8#$(stat -c %a "$base") & 0022) == 0 )) || die 'expected a root-controlled installation'
exec 9<"$base"
flock -n 9 || die 'another registration is in progress'
condition() {
    printf '[Unit]\nConditionPathIsSymbolicLink=!%s\n' "$selected"
}
[[ $(systemctl show tapshift-waydroid-a13.service -p ActiveState --value) == inactive ]] ||
    die 'stop the private Android session before changing the binding'
if [[ $# == 1 && $1 == --remove ]]; then
    [[ -L $selected && $(readlink "$selected") =~ ^/var/lib/tapshift-a13/session\.[a-zA-Z0-9]{8}/user$ ]] ||
        die 'no managed binding'
    for unit in "$socket" "$handler"; do
        [[ ! -L $units/$unit ]] && cmp -s "$base/$unit" "$units/$unit" || die 'unexpected service definition'
    done
    [[ ! -L $dropin ]] && condition | cmp -s - "$dropin" || die 'unexpected service condition'
    # Close the listener before checking for an in-flight connection. A
    # refused removal must leave an existing listener usable for retries.
    if systemctl is-active --quiet "$socket"; then
        trap 'systemctl start "$socket"' EXIT
    fi
    systemctl stop "$socket"
    pending=$(systemctl list-units --plain --no-legend --state=activating,active 'tapshift-waydroid-a13-start@*.service')
    [[ -z $pending ]] || die 'wait for activation to finish before removal'
    [[ $(systemctl show tapshift-waydroid-a13.service -p ActiveState --value) == inactive ]] ||
        die 'stop the private Android session before removal'
    systemctl disable "$socket"
    trap - EXIT
    for unit in "$socket" "$handler"; do
        unlink "$units/$unit"
        unlink "$base/$unit"
    done
    unlink "$dropin"
    unlink "$selected"
    systemctl daemon-reload
    exit 0
fi
[[ ( $# == 1 || $# == 2 ) && $1 =~ ^[1-9][0-9]{2,8}$ ]] || die 'usage: register-session.sh desktop-uid [session.XXXXXXXX] | --remove'
uid=$1
[[ $(id -u "$uid") == "$uid" ]] || die 'unknown desktop user'
[[ $(systemctl show waydroid-container.service -p ActiveState --value) == inactive ]] ||
    die 'the stock Waydroid service must already be inactive'
[[ $(getenforce) == Enforcing && -f /var/lib/waydroid/waydroid.cfg && -d /var/lib/waydroid/rootfs ]] ||
    die 'requires an initialized Waydroid host with SELinux Enforcing'
for path in "$base/bin" "$base/bin/tapshift" "$base/bin/start-session.sh" "$base/layer"; do
    [[ $(realpath -e "$path") == "$path" && $(stat -c %u "$path") == 0 ]] &&
        (( (8#$(stat -c %a "$path") & 0022) == 0 )) || die "expected a root-controlled path: $path"
done
for path in "$selected" "$units/$socket" "$units/$handler" "$base/$socket" "$base/$handler" "$dropin" \
    "$units/sockets.target.wants/$socket" /run/tapshift-waydroid-a13.sock; do
    [[ ! -e $path && ! -L $path ]] || die "refusing to replace $path"
done
[[ ! -L ${dropin%/*} ]] || die 'unexpected service directory'
[[ -x $base/bin/tapshift && -f $base/bin/start-session.sh && -d $base/layer ]] ||
    die 'incomplete installation'
# Fail before reserving Waydroid, including on an incompatible OTA. Use
# the same executable and memory limits as a subsequent cold activation.
systemd-run --quiet --collect --wait --pipe -p MemoryHigh=256M -p MemorySwapMax=0 \
    -p NoNewPrivileges=yes -p Wants=dev-binderfs.mount -p After=dev-binderfs.mount \
    -- /usr/bin/bash "$base/bin/start-session.sh" "$uid" --check </dev/null 2>&1 | cat >&2
created=()
fresh=
enabling=false
rollback() {
    local status=$?
    trap - EXIT
    set +e
    if $enabling; then
        systemctl disable --now "$socket"
    fi
    for path in "${created[@]}"; do
        unlink "$path"
    done
    if [[ -n $fresh ]]; then
        rmdir "$fresh/user" "$fresh" 2>/dev/null || true
    fi
    if (( ${#created[@]} )); then systemctl daemon-reload; fi
    exit "$status"
}
trap rollback EXIT
if [[ $# == 2 ]]; then
    [[ $2 =~ ^session\.[a-zA-Z0-9]{8}$ ]] || die 'invalid profile name'
    profile=$base/$2
    [[ -d $profile && ! -L $profile && $(stat -c %u:%a "$profile") == 0:711 &&
       -d $profile/user && ! -L $profile/user && $(stat -c %u:%a "$profile/user") == "$uid:700" ]] ||
        die 'unexpected profile owner or permissions'
else
    profile=$(mktemp -d "$base/session.XXXXXXXX")
    fresh=$profile
    chmod 0711 "$profile"
    install -d -o "$uid" -m 0700 "$profile/user"
fi
for path in "$base/$socket" "$base/$handler" "$units/$handler" "$units/$socket"; do
    (set -C; : >"$path")
    created+=("$path")
done
cat > "$base/$socket" <<EOF
[Unit]
Description=TapShift private Waydroid activation
[Socket]
ListenStream=/run/tapshift-waydroid-a13.sock
SocketUser=$uid
SocketMode=0600
RemoveOnStop=yes
Accept=yes
MaxConnections=1
[Install]
WantedBy=sockets.target
EOF
cat > "$base/$handler" <<EOF
[Unit]
Description=Prepare the selected TapShift Waydroid profile
Wants=dev-binderfs.mount
After=dev-binderfs.mount
[Service]
Type=oneshot
MemoryHigh=256M
MemorySwapMax=0
NoNewPrivileges=yes
StandardInput=null
StandardOutput=socket
StandardError=journal
TimeoutStartSec=75
ExecStart=/usr/bin/bash $base/bin/start-session.sh $uid ${profile##*/}
EOF
chmod 0644 "$base/$socket" "$base/$handler"
install -m 0644 "$base/$handler" "$units/$handler"
install -m 0644 "$base/$socket" "$units/$socket"
# Stock Waydroid starts at boot on Fedora. Reserve the shared container
# name only while the administrator's binding exists, including after a
# reboot. No changes to the vendor unit, its enabled state or D-Bus policy.
mkdir -p -m 0755 "${dropin%/*}"
(set -C; condition >"$dropin")
created+=("$dropin")
chmod 0644 "$dropin"
systemctl daemon-reload
ln -sT "$profile/user" "$selected"
created+=("$selected")
[[ $(systemctl show waydroid-container.service -p ActiveState --value) == inactive ]] ||
    die 'the stock Waydroid service started during registration'
enabling=true
systemctl enable --now "$socket"
trap - EXIT
printf 'Selected %s for uid %s\n' "${profile##*/}" "$uid"
