#!/usr/bin/bash
# Keep the signed launcher pair and the matching worker together. This tool
# is for an administrator with a trusted copy of the Linux distribution.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
fail() { echo "TapShift: $*" >&2; exit 1; }
case ${1:-} in
    --check|--refresh|--detach) [[ $# == 1 ]] || fail 'unexpected argument' ;;
    --install) [[ $# == 2 && $2 == /* ]] || fail 'use an absolute path to the ARM64 layer' ;;
    --restore) [[ $# == 2 && $2 =~ ^release\.[a-zA-Z0-9]{8}$ ]] || fail 'expected a release.XXXXXXXX name' ;;
    --attach) [[ $# == 2 && $2 =~ ^session\.[a-zA-Z0-9]{8}$ ]] || fail 'expected a session.XXXXXXXX name' ;;
    *) fail 'usage: waydroid/setup --check | --install /path/to/layer | --refresh | --restore release.XXXXXXXX | --detach | --attach session.XXXXXXXX' ;;
esac
pkg=$(cd -P -- "$(dirname -- "$0")/.." && pwd -P)
worker=tapshift-session-@WORKER@
actions=@ACTIONS@
if [[ $1 == --check ]]; then
    work=$(mktemp -d)
else
    owner=${SUDO_UID:-${PKEXEC_UID:-}}
    [[ $EUID == 0 && $owner =~ ^[1-9][0-9]{2,8}$ ]] ||
        fail 'use the local installer or sudo from the intended desktop account'
    work=$(mktemp -d /run/tapshift-setup.XXXXXXXX)
fi
trap 'rm -rf --one-file-system -- "$work"' EXIT
cd /
# The administrator trusts this file. Copy only fixed names and verify the
# protected copies, before using any of the other files or reserving Waydroid.
for name in "$worker" waydroid/{start-session.sh,register-session.sh,actions,TapShiftPlay.apk,TapShiftGame.apk}; do
    file=$pkg/$name
    [[ -f $file && ! -L $file && $(stat -c %s "$file") -le 67108864 ]] || fail "invalid file $name"
    install -Dm600 "$file" "$work/$name"
done
(
    cd "$work"
    sha256sum --strict --quiet -c - <<'HASHES'
@FILES@
HASHES
)
if [[ $1 == --check ]]; then
    echo 'TapShift system components verified'
    exit 0
fi
chmod 700 "$work/$worker"
admin=(/usr/bin/bash "$work/waydroid/register-session.sh")
pair=(--launchers "$work/waydroid" "$actions")
case $1 in
    --install) "${admin[@]}" "${pair[@]}" --install "$owner" "$work/$worker" "$2" ;;
    --refresh) "${admin[@]}" "${pair[@]}" --refresh "$owner" "$work/$worker" ;;
    --restore) "${admin[@]}" --restore "$owner" "$2" ;;
    --detach)
        path=$(readlink /etc/tapshift-waydroid-a13)
        [[ $path =~ ^/var/lib/tapshift-a13/(session\.[a-zA-Z0-9]{8})/user$ &&
           $(stat -c %u:%a "$path") == "$owner:700" ]] || fail 'unexpected profile'
        session=${path%/user}
        "${admin[@]}" --remove
        printf 'Detached %s. Android data preserved.\n' "${session##*/}"
        ;;
    --attach) "${admin[@]}" "$owner" "$2" ;;
esac
