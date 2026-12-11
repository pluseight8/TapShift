#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const TAPSHIFT: &str = env!("CARGO_BIN_EXE_tapshift");
const PLAY: &str = "com.android.vending";

fn waydroid_fixture() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let command = dir.path().join("waydroid");
    fs::write(&command, include_str!("fixtures/waydroid.sh")).unwrap();
    fs::set_permissions(command, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn fixture_env(command: &mut Command, path: &Path) {
    command
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", path.display()))
        .env("HOME", path)
        .env("XDG_RUNTIME_DIR", path)
        .env("XDG_DATA_HOME", path)
        .env("XDG_CURRENT_DESKTOP", "KDE");
}

#[test]
fn without_adb_store_opens_google_play_directly() {
    let temp = waydroid_fixture();
    let path = temp.path();
    // A previous launch may have left Google Play in the window-selection property.
    fs::write(path.join("active"), PLAY).unwrap();
    let mut cli = Command::new(TAPSHIFT);
    fixture_env(&mut cli, path);
    let output = cli.arg("store").output().unwrap();
    let calls = fs::read_to_string(path.join("calls")).unwrap();
    assert!(output.status.success(), "{output:?}\n{calls}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("В магазине найдите Brawl Stars"));
    let dispatches: Vec<_> = calls
        .lines()
        .filter(|line| line.starts_with("app ") && *line != "app list")
        .collect();
    assert_eq!(dispatches, ["app launch com.android.vending"]);
}

#[test]
fn active_android_user_launches_with_package_scoped_intents() {
    let temp = waydroid_fixture();
    let path = temp.path();
    let host_namespace = fs::read_link("/proc/self/ns/net").unwrap();
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/waydroid_adb.py");
    // Capability probes never run TapShift or open a network socket. Isolate
    // both the caller and the fake server before using ADB's real port 5037.
    let mut unshare = Command::new("unshare");
    unshare.args([
        "--user",
        "--map-root-user",
        "--net",
        "--",
        "sh",
        "-ec",
        "ip link set lo up && exec \"$@\"",
        "fixture",
    ]);
    let mut bwrap = Command::new("bwrap");
    bwrap
        .args(["--unshare-net", "--ro-bind", "/", "/", "--bind"])
        .arg(path)
        .arg(path)
        .arg("--");
    for mut isolated in [unshare, bwrap] {
        fixture_env(&mut isolated, path);
        let mut probe = Command::new(isolated.get_program());
        fixture_env(&mut probe, path);
        let probe = probe.args(isolated.get_args()).arg("true").output();
        if !probe.is_ok_and(|output| output.status.success()) {
            continue;
        }
        let output = isolated
            .arg("python3")
            .arg("-I")
            .arg(helper)
            .arg(TAPSHIFT)
            .arg(path)
            .arg(host_namespace)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    eprintln!(
        "Skipping private ADB CLI test: unshare with iproute2 or bubblewrap must permit a private network namespace."
    );
}
