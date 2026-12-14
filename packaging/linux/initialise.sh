#!/usr/bin/bash
# Included in the local desktop build. Invoked only after an explicit
# confirmation and system authorization, with the verified archive on stdin.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
cd /
owner=${PKEXEC_UID:-${SUDO_UID:-}}
[[ $EUID == 0 && $# == 2 && $1 =~ ^[a-f0-9]{64}$ &&
    $owner =~ ^[1-9][0-9]{2,8}$ && $owner == "$2" ]] || exit 10
base=/var/lib/tapshift-a13
selected=/etc/tapshift-waydroid-a13
stock=waydroid-container.service
[[ $(getenforce) == Enforcing && $(rpm -q --qf '%{VERSION}' waydroid) == 1.6.3 ]] || exit 11
unused() {
    local path
    for path in "$base" "$selected" /run/tapshift-waydroid-a13 /run/tapshift-waydroid-a13.sock; do
        [[ ! -e $path && ! -L $path ]] || return 1
    done
}
unused || exit 12
stage=$(mktemp -d /run/tapshift-local.XXXXXXXX)
restart=false
cleanup() {
    local status=$?
    trap - EXIT
    rm -rf --one-file-system -- "$stage"
    if $restart && [[ ! -e $selected && ! -L $selected ]]; then
        systemctl start "$stock" || exit 17
    fi
    exit "$status"
}
trap cleanup EXIT
# No path from the invoking user's home is read as root. The command line
# pins all bytes, including member names and the executable scripts.
head -c 33554433 >"$stage/input.gz"
[[ $(stat -c %s "$stage/input.gz") -le 33554432 ]] || exit 13
printf '%s  %s\n' "$1" "$stage/input.gz" | sha256sum --strict --quiet -c - || exit 13
tar -xzf "$stage/input.gz" -C "$stage" --no-same-owner --no-same-permissions
unlink "$stage/input.gz"
setup=$stage/waydroid/setup
"$setup" --check >/dev/null || exit 13
worker=("$stage"/tapshift-session-*)
[[ ${#worker[@]} == 1 && -x $worker ]] || exit 13
# Refuse an unsupported image or translation layer before reserving Waydroid.
images=$(/usr/bin/bash "$stage/waydroid/start-session.sh" --images) || exit 14
"$worker" pc arm64 prepare-waydroid "$images" "$stage/layer" "$stage/validated" >/dev/null || exit 14
rm -rf --one-file-system -- "$stage/validated"
unused || exit 12
case "$(systemctl show "$stock" -p ActiveState --value)" in
    inactive) ;;
    active)
        pid=$(systemctl show "$stock" -p MainPID --value)
        bus=(busctl --system --auto-start=no --timeout=5s call)
        [[ $pid =~ ^[1-9][0-9]*$ &&
           $("${bus[@]}" org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
               GetConnectionUnixProcessID s id.waydro.Container) == "u $pid" &&
           $("${bus[@]}" id.waydro.Container /ContainerManager id.waydro.ContainerManager GetSession) == 'a{ss} 0' ]] || exit 15
        restart=true
        systemctl stop "$stock" || exit 15
        ;;
    *) exit 15 ;;
esac
"$setup" --install "$stage/layer" || exit 16
restart=false
