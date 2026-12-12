#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$XDG_DATA_HOME/calls"
case "$*" in
    status)
        printf 'Session: RUNNING\nContainer: RUNNING\nSession user: test(%s)\nIP address: %s\n' "$(id -u)" "${TEST_WAYDROID_IP:-UNKNOWN}" ;;
    'prop get sys.boot_completed') echo 1 ;;
    'prop get persist.waydroid.multi_windows') echo true ;;
    'prop get waydroid.active_apps') cat "$XDG_DATA_HOME/active" ;;
    'prop set waydroid.active_apps com.android.vending'|'prop set waydroid.active_apps com.supercell.brawlstars')
        printf '%s\n' "$4" > "$XDG_DATA_HOME/active" ;;
    'app list')
        if [ -n "${TEST_WAYDROID_IP:-}" ]; then
            echo 'packageName: com.android.deskclock'
        else
            printf 'Name: Google Play Store\npackageName: com.android.vending\ncategories:\n\tandroid.intent.category.%s\n' "${TEST_CATEGORY:-LAUNCHER}"
        fi ;;
    'app launch com.android.vending')
        [ -z "${TEST_WAYDROID_IP:-}" ]
        printf '%s\n' "$3" > "$XDG_DATA_HOME/active" ;;
    *) printf 'Unexpected Waydroid command: %s\n' "$*" >&2; exit 64 ;;
esac
