#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn waydroid_store_uses_the_native_listing_and_falls_back_to_play() {
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = temp.path();
    let command = path.join("waydroid");
    fs::write(
        &command,
        r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$XDG_DATA_HOME/calls"
case "$*" in
  status)
    addr=UNKNOWN
    if [ "$TAPSHIFT_STORE_TEST" = moved ]; then
      addr=192.0.2.1
      if [ -f "$XDG_DATA_HOME/active" ]; then addr=192.0.2.2; fi
    fi
    printf 'Session: RUNNING\nContainer: RUNNING\nSession user: test(%s)\nIP address: %s\n' "$(id -u)" "$addr" ;;
  'prop get sys.boot_completed') printf '1\n' ;;
  'prop get persist.waydroid.multi_windows') printf 'true\n' ;;
  'prop get waydroid.active_apps') cat "$XDG_DATA_HOME/active" ;;
  'app list') printf 'packageName: com.android.vending\n' ;;
  'app intent android.intent.action.VIEW market://details?id=com.supercell.brawlstars')
    case "$TAPSHIFT_STORE_TEST" in
      play|moved) printf 'com.android.vending\n' > "$XDG_DATA_HOME/active" ;;
      chooser) printf 'Waydroid\n' > "$XDG_DATA_HOME/active" ;;
      unsupported) exit 2 ;;
    esac ;;
  'app launch com.android.vending') printf 'com.android.vending\n' > "$XDG_DATA_HOME/active" ;;
  *) printf 'Unexpected call: %s\n' "$*" >&2; exit 64 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
    let search = format!("{}:/usr/bin:/bin", path.display());
    for (mode, fallback, expected) in [
        ("play", false, "Ссылка на Brawl Stars отправлена в Waydroid"),
        ("chooser", true, "В магазине найдите Brawl Stars"),
        ("unsupported", true, "В магазине найдите Brawl Stars"),
        ("moved", false, "Сессия Waydroid изменилась"),
    ] {
        let data = path.join(mode);
        fs::create_dir(&data).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_tapshift"))
            .arg("store")
            .env("PATH", &search)
            .env("XDG_DATA_HOME", &data)
            .env("XDG_RUNTIME_DIR", path)
            .env("XDG_CURRENT_DESKTOP", "KDE")
            .env("TAPSHIFT_STORE_TEST", mode)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), mode != "moved", "{output:?}");
        let calls = fs::read_to_string(data.join("calls")).unwrap();
        assert!(calls.lines().any(|line| {
            line == "app intent android.intent.action.VIEW market://details?id=com.supercell.brawlstars"
        }));
        assert_eq!(
            calls
                .lines()
                .any(|line| line == "app launch com.android.vending"),
            fallback
        );
        let notice = if mode == "moved" {
            &output.stderr
        } else {
            &output.stdout
        };
        assert!(
            String::from_utf8_lossy(notice).contains(expected),
            "{output:?}"
        );
    }
}
