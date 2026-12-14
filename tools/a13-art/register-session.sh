#!/usr/bin/bash
# Optional admin setup on a dedicated, pre-provisioned Waydroid host.
# The socket has one fixed operation and does not accept any command input.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin
umask 077
die() { echo "TapShift: $*" >&2; exit 1; }
[[ $EUID == 0 ]] || die 'administrator required'
base=/var/lib/tapshift-a13
deploy=
refresh=false
launchers=
if [[ ${1:-} == --launchers ]]; then
    [[ $# -ge 4 && $3 =~ ^[0-9a-f]{64}$ && ( $4 == --install || $4 == --update || $4 == --refresh ) ]] ||
        die 'usage: register-session.sh --launchers DIRECTORY MANIFEST_SHA256 --install|--update|--refresh ...'
    launchers=$(realpath -e -- "$2")
    launcher_digest=$3
    shift 3
fi
case ${1:-} in
    --install|--update)
        # First-time installation requires explicit system authorization.
        # Socket activation never runs the installer or an Android binary.
        [[ ($1 == --install && $# == 4) || ($1 == --update && $# == 5) ]] ||
            die 'usage: register-session.sh --install UID BINARY LAYER | --update UID BINARY LAYER session.XXXXXXXX'
        [[ $1 == --update || -n $launchers ]] || die 'use --launchers DIRECTORY MANIFEST_SHA256 before --install'
        deploy=$1
        binary=$(realpath -e -- "$3")
        layer=$(realpath -e -- "$4")
        helper=$(dirname -- "$(realpath -e -- "$0")")/start-session.sh
        [[ -f $binary && -x $binary && -f $helper && -d $layer ]] || die 'incomplete installation source'
        set -- "$2" "${@:5}"
        if [[ $deploy == --install ]]; then
            [[ ! -e $base && ! -L $base ]] || die 'installation already exists'
            mkdir -m 0711 "$base"
            trap 'rmdir "$base" 2>/dev/null || true' EXIT
        fi
        ;;
esac
if [[ ${1:-} == --refresh || ${1:-} == --restore ]]; then
    [[ $# == 3 ]] || die 'usage: --refresh UID BINARY | --restore UID release.XXXXXXXX'
    refresh=true
    deploy=$1
    if [[ $deploy == --refresh ]]; then
        binary=$(realpath -e -- "$3")
        helper=$(dirname -- "$(realpath -e -- "$0")")/start-session.sh
        [[ -f $binary && -x $binary && -f $helper ]] || die 'incomplete installation source'
    else
        [[ $3 =~ ^release\.[a-zA-Z0-9]{8}$ ]] || die 'invalid release name'
        backup=$base/$3
    fi
    set -- "$2"
fi
cd /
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
check_binding() {
    [[ -L $selected && $(readlink "$selected") =~ ^/var/lib/tapshift-a13/session\.[a-zA-Z0-9]{8}/user$ ]] ||
        die 'no managed binding'
    local unit
    for unit in "$socket" "$handler"; do
        [[ ! -L $units/$unit ]] && cmp -s "$base/$unit" "$units/$unit" || die 'unexpected service definition'
    done
    [[ ! -L $dropin ]] && condition | cmp -s - "$dropin" || die 'unexpected service condition'
}
quiesce() {
    # Close the listener before checking for an in-flight connection. A
    # refused operation must leave an existing listener usable for retries.
    local pending
    systemctl stop "$socket"
    pending=$(systemctl list-units --plain --no-legend --state=activating,active 'tapshift-waydroid-a13-start@*.service')
    [[ -z $pending ]] || die 'wait for activation to finish'
    [[ $(systemctl show tapshift-waydroid-a13.service -p ActiveState --value) == inactive ]] ||
        die 'stop the private Android session before changing the binding'
}
if [[ $# == 1 && $1 == --remove ]]; then
    check_binding
    if systemctl is-active --quiet "$socket"; then
        trap 'systemctl start "$socket"' EXIT
    fi
    quiesce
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
if [[ $deploy != --install ]]; then
    for path in "$base/bin" "$base/bin/tapshift" "$base/bin/start-session.sh" "$base/layer"; do
        [[ $(realpath -e "$path") == "$path" && $(stat -c %u "$path") == 0 ]] &&
            (( (8#$(stat -c %a "$path") & 0022) == 0 )) || die "expected a root-controlled path: $path"
    done
    [[ -x $base/bin/tapshift && -f $base/bin/start-session.sh && -d $base/layer ]] ||
        die 'incomplete installation'
fi
if $refresh; then
    check_binding
    systemctl is-active --quiet "$socket" || die 'Android activation is not enabled'
    session=$(basename "$(dirname "$(readlink "$selected")")")
    grep -Fxq "ExecStart=/usr/bin/bash $base/bin/start-session.sh $uid $session" "$base/$handler" &&
        grep -Fxq "SocketUser=$uid" "$base/$socket" || die 'unexpected owner or profile'
    set -- "$uid" "$session"
else
    for path in "$selected" "$units/$socket" "$units/$handler" "$base/$socket" "$base/$handler" "$dropin" \
        "$units/sockets.target.wants/$socket" /run/tapshift-waydroid-a13.sock; do
        [[ ! -e $path && ! -L $path ]] || die "refusing to replace $path"
    done
fi
[[ ! -L ${dropin%/*} ]] || die 'unexpected service directory'
created=()
fresh=
enabling=false
resume=false
staging=
declare -A candidate=()
fingerprint() (
    cd "$1"
    for path in bin bin/launchers bin/tapshift bin/start-session.sh bin/launchers/{actions,TapShiftPlay.apk,TapShiftGame.apk}; do
        [[ ! -L $path && $(stat -c %u "$path") == 0 ]] &&
            (( (8#$(stat -c %a "$path") & 0022) == 0 )) || exit 1
    done
    sha256sum bin/tapshift bin/start-session.sh bin/launchers/{actions,TapShiftPlay.apk,TapShiftGame.apk}
)
swap_component() {
    local part=$1
    if $refresh || [[ $deploy == --update ]]; then
        mv -T --no-copy --exchange "$staging/$part" "$base/$part"
    elif [[ ${2:-} == undo ]]; then
        mv -T --no-copy "$base/$part" "$staging/$part"
    else
        mv -T --no-copy "$staging/$part" "$base/$part"
    fi
}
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
    # A signal may arrive just after renameat2 returns. Verify which
    # directory is live before exchanging anything or discarding staging.
    for part in "${!candidate[@]}"; do
        if [[ $(stat -c %d:%i "$base/$part" 2>/dev/null) == "${candidate[$part]}" ]]; then
            swap_component "$part" undo
        fi
        if [[ $(stat -c %d:%i "$staging/$part") != "${candidate[$part]}" ]]; then
            echo "Restore the previous components from $staging" >&2
            exit 1
        fi
    done
    if [[ -n $staging ]]; then rm -rf --one-file-system -- "$staging"; fi
    if [[ $deploy == --install ]]; then rmdir "$base" 2>/dev/null || true; fi
    if $resume; then systemctl start "$socket" || exit 1; fi
    exit "$status"
}
trap rollback EXIT
if [[ $# == 2 ]]; then
    [[ $2 =~ ^session\.[a-zA-Z0-9]{8}$ ]] || die 'invalid profile name'
    profile=$base/$2
    [[ -d $profile && ! -L $profile && $(stat -c %u:%a "$profile") == 0:711 &&
       -d $profile/user && ! -L $profile/user && $(stat -c %u:%a "$profile/user") == "$uid:700" ]] ||
        die 'unexpected profile owner or permissions'
fi
if [[ -n $deploy ]]; then
    staging=$(mktemp -d "$base/release.XXXXXXXX")
    if [[ $deploy == --restore ]]; then
        [[ -d $backup && ! -L $backup && $(stat -c %u:%a "$backup") == 0:700 &&
            -f $backup/previous.sha256 && ! -L $backup/previous.sha256 ]] ||
            die 'expected a managed system component backup'
        fingerprint "$backup" | cmp -s - "$backup/previous.sha256" || die 'saved components have changed'
        binary=$backup/bin/tapshift
        helper=$backup/bin/start-session.sh
        launchers=$backup/bin/launchers
        launcher_digest=$(sha256sum <"$launchers/actions" | cut -d' ' -f1)
    fi
    install -Dm755 "$binary" "$staging/bin/tapshift"
    install -m755 "$helper" "$staging/bin/start-session.sh"
    if [[ -n $launchers ]]; then
        install -d -m755 "$staging/bin/launchers"
        for name in actions TapShiftPlay.apk TapShiftGame.apk; do
            file=$launchers/$name
            [[ -f $file && ! -L $file && $(stat -c %s "$file") -le 1048576 ]] ||
                die 'invalid Android launcher file'
            install -m644 "$file" "$staging/bin/launchers/$name"
        done
        printf '%s  %s\n' "$launcher_digest" "$staging/bin/launchers/actions" |
            sha256sum --strict --quiet -c -
    elif [[ ( $deploy == --update || $deploy == --refresh ) && -d $base/bin/launchers ]]; then
        # A graphics update alone must not silently disable the Android checks.
        cp -a -- "$base/bin/launchers" "$staging/bin/launchers"
    else
        die 'provide the TapShift entry points with --launchers'
    fi
    parts=(bin)
    if $refresh; then
        # A registered profile never changes layer or data directories here.
        # Exchange one whole bin directory, including both Android launchers.
        fingerprint "$base" >"$staging/previous.sha256"
        fingerprint "$staging" >/dev/null
        resume=true
        quiesce
    else
        # Preserve the manifest and notices. No third-party APK, device data
        # or system images enter the release.
        images=$(/usr/bin/bash "$staging/bin/start-session.sh" --images)
        systemd-run --quiet --scope -p MemoryHigh=256M -p MemorySwapMax=0 -- \
            "$staging/bin/tapshift" pc arm64 prepare-waydroid "$images" "$layer" "$staging/work" >/dev/null
        mv -T "$staging/work/notice" "$staging/layer"
        mv -T "$staging/work/overlay/system" "$staging/layer/system"
        unlink "$staging/work/waydroid.cfg"
        rmdir "$staging/work/overlay/vendor" "$staging/work/overlay" "$staging/work"
        parts+=(layer)
    fi
    for part in "${parts[@]}"; do
        candidate[$part]=$(stat -c %d:%i "$staging/$part")
        swap_component "$part"
    done
fi
# Fail before reserving Waydroid, including on an incompatible OTA. Use
# the same executable and memory limits as a subsequent cold activation.
systemd-run --quiet --collect --wait --pipe -p MemoryHigh=256M -p MemorySwapMax=0 \
    -p NoNewPrivileges=yes -p Wants=dev-binderfs.mount -p After=dev-binderfs.mount \
    -- /usr/bin/bash "$base/bin/start-session.sh" "$uid" --check </dev/null 2>&1 | cat >&2
if $refresh; then
    # Once the listener opens a new activation could race any exchange.
    # The validated release is committed at this point.
    trap - EXIT
    printf 'Previous components saved in %s\n' "$staging"
    systemctl start "$socket"
    exit 0
fi
if [[ $# == 1 ]]; then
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
(set -C; : >"$dropin")
created+=("$dropin")
condition >"$dropin"
chmod 0644 "$dropin"
systemctl daemon-reload
ln -sT "$profile/user" "$selected"
created+=("$selected")
[[ $(systemctl show waydroid-container.service -p ActiveState --value) == inactive ]] ||
    die 'the stock Waydroid service started during registration'
enabling=true
systemctl enable --now "$socket"
trap - EXIT
if [[ $deploy == --install ]]; then rmdir "$staging"; fi
if [[ $deploy == --update ]]; then printf 'Previous runtime saved in %s\n' "$staging"; fi
printf 'Selected %s for uid %s\n' "${profile##*/}" "$uid"
