//! Scoped Wayland input adapter for an administrator-provisioned Android
//! session. No host-wide devices, grabs, ADB connection or screen capture.
mod pad;
mod protocol;
mod wire;

use super::{command::waydroid_command, lifecycle, waydroid_profile};
use nix::sys::{
    signal::{SigSet, Signal},
    signalfd::SignalFd,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
    net::sockopt::socket_peercred,
    process::{PidfdFlags, getppid, pidfd_open},
};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::{
        fd::OwnedFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::Duration,
};

const GAME_WINDOW: &str = "waydroid.com.supercell.brawlstars";
const PREFIX: &str = "tapshift-input-";
const INPUT_ERROR: &str = "Не удалось подключить ручное управление Waydroid.";

fn check() -> Result<(), String> {
    let entries = waydroid_profile::entry_points()?.ok_or(INPUT_ERROR)?;
    entries.require_active()?;
    if lifecycle::uid()? == 0 {
        return Err(INPUT_ERROR.into());
    }
    lifecycle::require_wayland()
}

fn socket_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|n| n.strip_suffix("/w"))
        .is_some_and(|s| s.len() == 10 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

// Keep the existing manager PID and D-Bus ownership checks intact. The
// helper owns only the temporary socket and exits with this exact PID.
pub(crate) fn session() -> Result<String, String> {
    check()?;
    let mut command = waydroid_command("waydroid")?;
    command.args(["session", "start"]);
    // The hardware-only profile has a pre-start check pinning wayland-0.
    if !Path::new("/run/tapshift-waydroid-a13/panel").exists() {
        let (reader, writer) = UnixStream::pair().map_err(|_| INPUT_ERROR)?;
        reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|_| INPUT_ERROR)?;
        let mut helper = Command::new(env::current_exe().map_err(|_| INPUT_ERROR)?)
            .arg("--waydroid-input-worker")
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| INPUT_ERROR)?;
        let mut name = String::new();
        if BufReader::new(reader).read_line(&mut name).is_err() || !socket_name(name.trim()) {
            let _ = helper.kill();
            let _ = helper.wait();
            return Err(INPUT_ERROR.into());
        }
        command.env("WAYLAND_DISPLAY", name.trim());
    }
    Err(format!("Не удалось запустить Waydroid. {}", command.exec()))
}

pub(crate) fn worker() -> Result<String, String> {
    check()?;
    let runtime = lifecycle::runtime_dir()?;
    let uid = lifecycle::uid()?;
    let host = runtime.join(env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into()));
    let metadata = host.symlink_metadata().map_err(|_| INPUT_ERROR)?;
    if !metadata.file_type().is_socket() || metadata.uid() != uid {
        return Err(INPUT_ERROR.into());
    }
    let parent = getppid().ok_or(INPUT_ERROR)?;
    let lifetime = pidfd_open(parent, PidfdFlags::empty()).map_err(|_| INPUT_ERROR)?;
    if getppid() != Some(parent) {
        return Err(INPUT_ERROR.into());
    }
    // A user service may terminate the entire control group as the session
    // exits. Wake poll and drop the private directory on that path as well.
    let mut signals = SigSet::empty();
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        signals.add(signal);
    }
    signals.thread_block().map_err(|_| INPUT_ERROR)?;
    let shutdown = SignalFd::new(&signals).map_err(|_| INPUT_ERROR)?;
    let dir = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(10)
        .tempdir_in(&runtime)
        .map_err(|_| INPUT_ERROR)?;
    let path = dir.path().join("w");
    let listener = UnixListener::bind(&path).map_err(|_| INPUT_ERROR)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|_| INPUT_ERROR)?;
    listener.set_nonblocking(true).map_err(|_| INPUT_ERROR)?;
    let name = path.strip_prefix(&runtime).map_err(|_| INPUT_ERROR)?;
    writeln!(io::stdout(), "{}", name.display()).map_err(|_| INPUT_ERROR)?;
    let active = Arc::new(());
    loop {
        let mut fds = [
            PollFd::new(&lifetime, PollFlags::IN),
            PollFd::new(&shutdown, PollFlags::IN),
            PollFd::new(&listener, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Err(Errno::INTR) => continue,
            Err(_) => return Err(INPUT_ERROR.into()),
            Ok(_) => {}
        }
        if !fds[0].revents().is_empty() || !fds[1].revents().is_empty() {
            break;
        }
        let (client, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(INPUT_ERROR.into()),
        };
        // Same user as Waydroid or its container service. No listening TCP
        // socket, and no global access to the user's other Wayland clients.
        if Arc::strong_count(&active) > 8
            || !socket_peercred(&client)
                .is_ok_and(|c| matches!(c.uid.as_raw(), 0) || c.uid.as_raw() == uid)
        {
            continue;
        }
        let desktop = UnixStream::connect(&host).map_err(|_| INPUT_ERROR)?;
        let guard = active.clone();
        thread::Builder::new()
            .name("waydroid-input".into())
            .spawn(move || {
                let _guard = guard;
                let _ = wire::relay(client, desktop);
            })
            .map_err(|_| INPUT_ERROR)?;
    }
    Ok(String::new())
}
