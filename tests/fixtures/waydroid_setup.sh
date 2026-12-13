#!/bin/sh
set -eu
program=${0##*/}
manager="$XDG_DATA_HOME/manager.pid"
owner="$XDG_DATA_HOME/manager.owner"
windows="$XDG_DATA_HOME/multi_windows"
printf '%s %s\n' "$program" "$*" >> "$XDG_DATA_HOME/calls"
case "$program $1" in
    "gdbus introspect") echo 'interface id.waydro.Initializer {' ;;
    "gdbus monitor")
        echo 'The name id.waydro.Container is owned by :1.42'
        echo "/Initializer: id.waydro.Initializer.ProgressChanged ('Preparing image',)"
        if [ "$TEST_INIT_EVENT" = Finished ]; then
            touch "$XDG_DATA_HOME/prepared"
        fi
        printf '/Initializer: id.waydro.Initializer.%s ()\n' "$TEST_INIT_EVENT" ;;
    "gdbus call")
        # A fresh host requests the GAPPS initializer. An existing configuration
        # makes TapShift observe the same signals from the running installer.
        case "$*" in
            *"id.waydro.Initializer.Init "*"GAPPS"*) echo '()' ;;
            *"NameHasOwner id.waydro.Session")
                if [ -f "$manager" ]; then echo '(true,)'; else echo '(false,)'; fi ;;
            *"GetNameOwner id.waydro.Session")
                [ -f "$owner" ] || exit 1
                printf "('%s',)\n" "$(cat "$owner")" ;;
            *"GetConnectionUnixProcessID :1.42"|*"GetConnectionUnixProcessID :1.43")
                printf '(uint32 %s,)\n' "$(cat "$manager")" ;;
            "call --session --dest :1.42 --object-path /SessionManager --method id.waydro.SessionManager.Stop")
                # The manager can disappear even after the final owner check.
                if [ "$TEST_SESSION" = replaced ]; then
                    echo ':1.99' > "$owner"
                    echo 'replaced' > "$manager"
                fi
                if [ "$(cat "$owner")" != :1.42 ]; then
                    echo 'org.freedesktop.DBus.Error.NameHasNoOwner' >&2
                    exit 1
                fi
                rm "$manager" "$owner" "$XDG_DATA_HOME/booting"
                echo '()' ;;
            *) exit 64 ;;
        esac ;;
    "waydroid status")
        if [ ! -f "$XDG_DATA_HOME/prepared" ]; then
            echo 'Waydroid is not initialized, run "waydroid init"'
        elif [ "$TEST_SESSION" != running ] && [ ! -f "$manager" ]; then
            echo 'Session: STOPPED'
        else
            address=${TEST_WAYDROID_IP:-UNKNOWN}
            if [ -n "${TEST_LEASE:-}" ] && [ -f "$windows" ]; then
                if [ ! -f "$XDG_DATA_HOME/listed" ]; then
                    address=UNKNOWN
                elif [ ! -f "$XDG_DATA_HOME/lease" ]; then
                    touch "$XDG_DATA_HOME/lease"
                    address=UNKNOWN
                elif [ "$TEST_LEASE" = replaced ]; then
                    echo ':1.99' > "$owner"
                fi
            fi
            printf 'Session: RUNNING\nContainer: RUNNING\nSession user: test(%s)\nIP address: %s\n' "$(id -u)" "$address"
        fi ;;
    "waydroid session")
        [ "$TEST_SESSION" != running ]
        case "$2" in
            start)
                launcher_pid=$PPID
                case "$TEST_SESSION" in
                    cold|offline)
                        if [ "$TEST_SESSION" = offline ] || [ ! -f "$XDG_DATA_HOME/retry" ]; then
                            touch "$XDG_DATA_HOME/retry"
                            echo '[14:43:54] WayDroid container is not listening'
                            exit 0
                        fi ;;
                    failed)
                        echo '[14:43:54] OSError: Container failed to start'
                        exit 0 ;;
                esac
                if [ -f "$windows" ]; then echo ':1.43'; else echo ':1.42'; fi > "$owner"
                echo "$$" > "$manager"
                while [ -d "/proc/$launcher_pid" ] && [ "$(cat "$manager" 2>/dev/null)" = "$$" ]; do
                    sleep 0.05
                done ;;
            *) exit 64 ;;
        esac ;;
    "waydroid prop")
        case "$*" in
            'prop get ro.product.cpu.abilist') echo 'x86_64,arm64-v8a,x86' ;;
            'prop get ro.dalvik.vm.native.bridge') echo 'libberberis_arm64.so' ;;
            'prop get ro.build.version.sdk') echo "${TEST_ANDROID_SDK:-33}" ;;
            'prop get sys.boot_completed')
                if [ -f "$XDG_DATA_HOME/booting" ]; then
                    echo 1
                else
                    touch "$XDG_DATA_HOME/booting"
                    echo 0
                fi ;;
            'prop get persist.waydroid.multi_windows')
                if [ "$TEST_SESSION" = external-inspect ]; then echo ':1.99' > "$owner"; fi
                if [ -f "$windows" ]; then echo true; else echo false; fi ;;
            'prop set persist.waydroid.multi_windows true')
                touch "$windows"
                if [ "$TEST_SESSION" = external-apply ]; then echo ':1.99' > "$owner"; fi ;;
            'prop get waydroid.active_apps') cat "$XDG_DATA_HOME/active" ;;
            'prop set waydroid.active_apps com.android.vending'|'prop set waydroid.active_apps com.supercell.brawlstars')
                printf '%s\n' "$4" > "$XDG_DATA_HOME/active" ;;
            *) exit 64 ;;
        esac ;;
    "waydroid app")
        if [ "$*" = "app launch com.android.vending" ]; then
            printf '%s\n' "$3" > "$XDG_DATA_HOME/active"
            exit 0
        fi
        [ "$*" = "app list" ]
        if [ -n "${TEST_LATE_STORE:-}" ] && [ ! -f "$XDG_DATA_HOME/partial" ]; then
            touch "$XDG_DATA_HOME/partial"
            printf 'packageName: com.android.settings\ncategories:\n\tandroid.intent.category.LAUNCHER\n'
            exit 0
        fi
        if [ "${TEST_LATE_STORE:-}" = replaced ]; then
            echo ':1.99' > "$owner"
        fi
        if [ -n "${TEST_LEASE:-}" ] && [ -f "$windows" ]; then
            touch "$XDG_DATA_HOME/listed"
        fi
        printf 'packageName: %s\ncategories:\n\tandroid.intent.category.LAUNCHER\n' "$TEST_LAUNCHABLE_PACKAGE" ;;
    *) exit 64 ;;
esac
