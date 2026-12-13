#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    },
    path::Path,
    process::{Command, Output},
};

const TAPSHIFT: &str = env!("CARGO_BIN_EXE_tapshift");
const PLAY: &str = "com.android.vending";

fn waydroid_fixture(script: &str, programs: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    // Never open the executable for writing. A concurrent fork can inherit
    // that descriptor and cause ETXTBSY before the fixture logs its first call.
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(script);
    assert_ne!(source.metadata().unwrap().permissions().mode() & 0o111, 0);
    for program in programs {
        symlink(&source, dir.path().join(program)).unwrap();
    }
    dir
}

fn session_fixture() -> tempfile::TempDir {
    waydroid_fixture("waydroid_setup.sh", &["waydroid", "gdbus"])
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

fn fixture_calls(path: &Path, output: &Output) -> String {
    fs::read_to_string(path.join("calls")).unwrap_or_else(|error| {
        panic!("Cannot read Waydroid calls: {error}. TapShift exited with {output:?}")
    })
}

#[test]
fn without_adb_a_store_package_without_a_launcher_is_not_opened() {
    let temp = waydroid_fixture("waydroid.sh", &["waydroid"]);
    let mut cli = Command::new(TAPSHIFT);
    fixture_env(&mut cli, temp.path());
    let output = cli
        .env("TEST_CATEGORY", "INFO")
        .arg("store")
        .output()
        .unwrap();
    let calls = fixture_calls(temp.path(), &output);
    assert!(!output.status.success(), "{output:?}\n{calls}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Google Play"));
    assert!(!calls.contains("app launch") && !calls.contains("app intent"));
}

#[test]
fn without_adb_store_opens_google_play_directly() {
    let temp = waydroid_fixture("waydroid.sh", &["waydroid"]);
    let path = temp.path();
    // A previous launch may have left Google Play in the window-selection property.
    fs::write(path.join("active"), PLAY).unwrap();
    let mut cli = Command::new(TAPSHIFT);
    fixture_env(&mut cli, path);
    let output = cli.arg("store").output().unwrap();
    let calls = fixture_calls(path, &output);
    assert!(output.status.success(), "{output:?}\n{calls}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("В магазине найдите Brawl Stars"));
    let dispatches: Vec<_> = calls
        .lines()
        .filter(|line| line.starts_with("app ") && *line != "app list")
        .collect();
    assert_eq!(dispatches, ["app launch com.android.vending"]);
}

#[test]
fn cold_start_retries_only_a_stopped_session_without_a_listener_once() {
    for (state, attempts, success) in [
        ("cold", 2, true),
        ("offline", 2, false),
        ("failed", 1, false),
    ] {
        let temp = session_fixture();
        let path = temp.path();
        let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
        fs::write(path.join("prepared"), "").unwrap();
        fs::write(path.join("multi_windows"), "").unwrap();
        let mut cli = Command::new("timeout");
        fixture_env(&mut cli, path);
        let output = cli
            .args(["10", TAPSHIFT, "pc", "start"])
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("TEST_LAUNCHABLE_PACKAGE", PLAY)
            .env("TEST_SESSION", state)
            .output()
            .unwrap();
        let calls = fixture_calls(path, &output);
        let evidence = format!("{state}: {output:?}\n{calls}");
        assert_eq!(output.status.success(), success, "{evidence}");
        assert_eq!(
            calls.matches("waydroid session start").count(),
            attempts,
            "{evidence}"
        );
        assert_eq!(
            calls.matches("waydroid app list").count(),
            usize::from(success),
            "{evidence}"
        );
        assert!(
            !calls.contains("Manager.Stop")
                && !calls.contains("session stop")
                && !calls.contains("app launch")
                && !calls.contains("app intent"),
            "{evidence}"
        );
        if !success {
            let expected = if state == "offline" {
                "служба Waydroid недоступна"
            } else {
                "не смог запустить контейнер"
            };
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(expected),
                "{evidence}"
            );
        }
    }
}

fn run_setup(event: &str, package: &str, session: &str) -> (Output, String) {
    let temp = session_fixture();
    let path = temp.path();
    let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
    let mut cli = Command::new("timeout");
    fixture_env(&mut cli, path);
    let output = cli
        .args(["15", TAPSHIFT, "pc", "setup"])
        .env("WAYLAND_DISPLAY", "wayland-test")
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            format!("unix:path={}/no-bus", path.display()),
        )
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/no-bus", path.display()),
        )
        .env("TEST_INIT_EVENT", event)
        .env("TEST_LAUNCHABLE_PACKAGE", package)
        .env("TEST_SESSION", session)
        .output()
        .unwrap();
    let calls = fixture_calls(path, &output);
    let attaches = Path::new("/var/lib/waydroid/waydroid.cfg")
        .try_exists()
        .unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|c| c.contains("id.waydro.Initializer.Init "))
            .count(),
        usize::from(!attaches),
        "{output:?}\n{calls}"
    );
    (output, calls)
}

#[test]
fn setup_confirms_google_play_after_the_initializer_finishes() {
    for (event, package, success) in [
        ("Finished", PLAY, true),
        ("Finished", "com.android.deskclock", false),
        ("Finished", "com.android.vending.extra", false),
        ("Interrupted", PLAY, false),
    ] {
        let (output, calls) = run_setup(event, package, "running");
        let evidence = format!("{event} {package}: {output:?}\n{calls}");
        assert_ne!(output.status.code(), Some(124), "{evidence}");
        assert_eq!(output.status.success(), success, "{evidence}");
        assert!(
            calls.lines().any(|c| c.starts_with("gdbus monitor ")),
            "{evidence}"
        );
        assert!(
            !calls.contains("waydroid session ")
                && !calls.contains("Manager.Stop")
                && !calls.contains("waydroid prop set "),
            "{evidence}"
        );
        let apps: Vec<_> = calls
            .lines()
            .filter(|c| c.starts_with("waydroid app "))
            .collect();
        if event == "Finished" {
            assert_eq!(apps, ["waydroid app list"], "{evidence}");
            let before_list = calls.split_once("waydroid app list").unwrap().0;
            assert!(
                before_list
                    .lines()
                    .filter(|c| *c == "waydroid prop get sys.boot_completed")
                    .count()
                    >= 2,
                "{evidence}"
            );
            if success {
                assert_eq!(
                    String::from_utf8_lossy(&output.stdout).trim(),
                    "Android загрузился. Найдена точка запуска магазина.",
                    "{evidence}"
                );
            } else {
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains("Google Play"),
                    "{evidence}"
                );
            }
        } else {
            assert!(
                apps.is_empty() && !calls.contains("sys.boot_completed"),
                "{evidence}"
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("прервал"),
                "{evidence}"
            );
        }
    }
}

const STOP_OWNED: &str = "gdbus call --session --dest :1.42 --object-path /SessionManager --method id.waydro.SessionManager.Stop";

fn setup_session_calls(calls: &str) -> Vec<&str> {
    let dbus = "gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.";
    calls
        .lines()
        .map(|c| c.strip_prefix(dbus).unwrap_or(c))
        .filter(|c| {
            c.starts_with("waydroid session ")
                || c.starts_with("waydroid container ")
                || c.starts_with("waydroid prop set ")
                || c.starts_with("waydroid app ")
                || c.starts_with("GetNameOwner ")
                || c.starts_with("GetConnectionUnixProcessID ")
                || c.contains("Manager.Stop")
        })
        .collect()
}

#[test]
fn pc_start_prepares_windows_once_only_for_its_own_play_session() {
    for (session, package, restart) in [
        ("stopped", PLAY, true),
        ("running", PLAY, false),
        ("stopped", "com.android.deskclock", false),
    ] {
        let temp = session_fixture();
        let path = temp.path();
        let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
        fs::write(path.join("prepared"), "").unwrap();
        let mut cli = Command::new("timeout");
        fixture_env(&mut cli, path);
        let output = cli
            .args(["15", TAPSHIFT, "pc", "start"])
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("TEST_LAUNCHABLE_PACKAGE", package)
            .env("TEST_SESSION", session)
            .output()
            .unwrap();
        let calls = fixture_calls(path, &output);
        let evidence = format!("{session} {package}: {output:?}\n{calls}");
        assert!(output.status.success(), "{evidence}");
        assert_eq!(
            calls.matches(STOP_OWNED).count(),
            usize::from(restart),
            "{evidence}"
        );
        assert_eq!(
            calls.matches("waydroid prop set ").count(),
            usize::from(restart),
            "{evidence}"
        );
        assert_eq!(
            calls.matches("waydroid app list").count(),
            if package == PLAY {
                1 + usize::from(restart)
            } else {
                4
            },
            "{evidence}"
        );
        assert_eq!(path.join("multi_windows").exists(), restart, "{evidence}");
        assert!(
            !calls.contains("session stop")
                && !calls.contains("app launch")
                && !calls.contains("app intent"),
            "{evidence}"
        );
    }
}

#[test]
fn cold_store_rechecks_partial_inventory_without_replaying_the_launch() {
    for mode in ["late", "replaced"] {
        let temp = session_fixture();
        let path = temp.path();
        let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
        for marker in ["prepared", "multi_windows"] {
            fs::write(path.join(marker), "").unwrap();
        }
        let mut cli = Command::new("timeout");
        fixture_env(&mut cli, path);
        let output = cli
            .args(["15", TAPSHIFT, "store"])
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("TEST_LAUNCHABLE_PACKAGE", PLAY)
            .env("TEST_LATE_STORE", mode)
            .env("TEST_SESSION", "stopped")
            .output()
            .unwrap();
        let calls = fixture_calls(path, &output);
        let evidence = format!("{mode}: {output:?}\n{calls}");
        assert_eq!(output.status.success(), mode == "late", "{evidence}");
        assert_eq!(calls.matches("waydroid app list").count(), 2, "{evidence}");
        assert_eq!(
            calls.matches("waydroid session start").count(),
            1,
            "{evidence}"
        );
        assert_eq!(
            calls.matches("waydroid app launch").count(),
            usize::from(mode == "late"),
            "{evidence}"
        );
        assert!(
            !calls.contains("Manager.Stop") && !calls.contains("app intent"),
            "{evidence}"
        );
        if mode == "replaced" {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("Сессия Waydroid изменилась"),
                "{evidence}"
            );
        }
    }
}

#[test]
fn store_restarts_only_the_explicitly_approved_external_manager() {
    let changed = "Сессия Waydroid изменилась";
    for (session, explicit, error) in [
        ("external", true, None),
        ("external", false, Some("--enable-windows")),
        ("external-no-owner", true, Some("владельца сессии")),
        ("external-inspect", true, Some(changed)),
        ("external-apply", true, Some(changed)),
    ] {
        let temp = session_fixture();
        let path = temp.path();
        let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
        for file in ["prepared", "booting", "manager.pid"] {
            fs::write(path.join(file), "external").unwrap();
        }
        if session != "external-no-owner" {
            fs::write(path.join("manager.owner"), ":1.42\n").unwrap();
        }
        let mut cli = Command::new("timeout");
        fixture_env(&mut cli, path);
        cli.args(["15", TAPSHIFT, "store"])
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("TEST_LAUNCHABLE_PACKAGE", PLAY)
            .env("TEST_SESSION", session);
        if explicit {
            cli.arg("--enable-windows");
        }
        let output = cli.output().unwrap();
        let calls = fixture_calls(path, &output);
        let evidence = format!("{session} explicit={explicit}: {output:?}\n{calls}");
        assert_eq!(
            output.status.code(),
            Some(i32::from(error.is_some())),
            "{evidence}"
        );
        if let Some(message) = error {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(message),
                "{evidence}"
            );
        }
        assert!(!calls.contains("session stop"), "{evidence}");
        assert_eq!(
            path.join("multi_windows").exists(),
            error.is_none() || session == "external-apply",
            "{evidence}"
        );
        for action in [
            "Manager.Stop",
            STOP_OWNED,
            "waydroid session start",
            "waydroid app launch com.android.vending",
        ] {
            assert_eq!(
                calls.matches(action).count(),
                usize::from(error.is_none()),
                "{evidence}"
            );
        }
    }
}

#[test]
fn setup_applies_window_settings_and_rechecks_play_after_one_owned_restart() {
    let (output, calls) = run_setup("Finished", PLAY, "stopped");
    assert!(output.status.success(), "{output:?}\n{calls}");
    assert_eq!(
        setup_session_calls(&calls),
        [
            "waydroid session start",
            "waydroid app list",
            "GetNameOwner id.waydro.Session",
            "GetConnectionUnixProcessID :1.42",
            "GetNameOwner id.waydro.Session",
            "waydroid prop set persist.waydroid.multi_windows true",
            "GetNameOwner id.waydro.Session",
            STOP_OWNED,
            "waydroid session start",
            "waydroid app list",
        ],
        "{calls}"
    );
}

#[test]
fn setup_stops_its_own_session_if_google_play_is_missing() {
    let (output, calls) = run_setup("Finished", "com.android.deskclock", "stopped");
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains("Google Play"),
        "{output:?}\n{calls}"
    );
    let owner = "GetNameOwner id.waydro.Session";
    let pid = "GetConnectionUnixProcessID :1.42";
    let mut expected = vec!["waydroid session start", "waydroid app list", owner, pid];
    // Retry only on the owned session and check its owner around every read.
    expected.extend([owner, pid]);
    for _ in 0..3 {
        expected.extend([owner, "waydroid app list", owner]);
    }
    expected.push(STOP_OWNED);
    assert_eq!(setup_session_calls(&calls), expected, "{calls}");
}

#[test]
fn setup_does_not_stop_the_replacement_session_when_ownership_changes() {
    let (output, calls) = run_setup("Finished", PLAY, "replaced");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("NameHasNoOwner"),
        "{output:?}\n{calls}"
    );
    assert_eq!(
        setup_session_calls(&calls),
        [
            "waydroid session start",
            "waydroid app list",
            "GetNameOwner id.waydro.Session",
            "GetConnectionUnixProcessID :1.42",
            "GetNameOwner id.waydro.Session",
            "waydroid prop set persist.waydroid.multi_windows true",
            "GetNameOwner id.waydro.Session",
            STOP_OWNED,
        ],
        "{calls}"
    );
}

#[test]
fn active_android_user_launches_with_package_scoped_intents() {
    let temp = session_fixture();
    let path = temp.path();
    let _wayland = UnixListener::bind(path.join("wayland-test")).unwrap();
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
