//! Process ownership and coordination of Waydroid actions on the Linux host.
use super::command::{run, waydroid_command, waydroid_error};
use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{BufRead, BufReader},
    os::fd::OwnedFd,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const RECHECK: Duration = Duration::from_millis(450);
const SESSION_SERVICE: &str = "id.waydro.Session";

pub(super) fn uid() -> Result<u32, String> {
    fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .map_err(|error| error.to_string())
}

pub(super) fn runtime_dir() -> Result<PathBuf, String> {
    let uid = uid()?;
    let path = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    let meta =
        fs::metadata(&path).map_err(|_| "Системный каталог пользовательской сессии недоступен.")?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err("Не удалось подтвердить системный каталог пользовательской сессии.".into());
    }
    Ok(path)
}

// CLI and GUI requests share a per-user file lock. Read-only inspection
// remains independent so it can observe a session whilst it starts.
pub(super) fn lock_launcher(deadline: Instant) -> Result<File, String> {
    lock_file(&runtime_dir()?.join("tapshift-waydroid.lock"), deadline)
}

pub(super) fn lock_file(path: &Path, deadline: Instant) -> Result<File, String> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("Не удалось открыть блокировку Android-среды: {error}"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => pause(deadline),
            Err(TryLockError::WouldBlock) => {
                return Err("Предыдущий запрос к Android-среде ещё выполняется.".into());
            }
            Err(TryLockError::Error(error)) => {
                return Err(format!("Не удалось заблокировать Android-среду: {error}"));
            }
        }
    }
}

pub(super) fn pause(deadline: Instant) {
    thread::sleep(RECHECK.min(deadline.saturating_duration_since(Instant::now())));
}

pub(super) fn require_wayland() -> Result<(), String> {
    let display = env::var_os("WAYLAND_DISPLAY")
        .filter(|name| !name.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| "wayland-0".into());
    let socket = if display.is_absolute() {
        display
    } else {
        runtime_dir()?.join(display)
    };
    if !fs::metadata(socket).is_ok_and(|meta| meta.file_type().is_socket()) {
        return Err("Для запуска Android нужна активная графическая сессия Wayland.".into());
    }
    Ok(())
}

// Waydroid keeps its foreground session manager for the session's lifetime.
// Once the request ends, retain the manager and reap it when it stops.
#[derive(Default)]
struct StartupLog {
    failure: Option<String>,
    no_listener: bool,
    concurrent: bool,
    stream_closed: bool,
}

pub(super) enum StartupState {
    Waiting,
    NoListener,
}

pub(super) struct Startup {
    child: Option<Child>,
    log: Arc<Mutex<StartupLog>>,
}

impl Startup {
    pub(super) fn spawn() -> Result<Self, String> {
        require_wayland()?;
        let (reader, writer) = UnixStream::pair()
            .map_err(|error| format!("Не удалось открыть журнал запуска Waydroid: {error}"))?;
        let output = writer
            .try_clone()
            .map_err(|error| format!("Не удалось открыть журнал запуска Waydroid: {error}"))?;
        let mut command = if super::waydroid_profile::entry_points()?.is_some() {
            let mut session =
                std::process::Command::new(env::current_exe().map_err(|e| e.to_string())?);
            session.arg("--waydroid-session");
            session
        } else {
            let mut session = waydroid_command("waydroid")?;
            session.args(["session", "start"]);
            session
        };
        let child = command
            .process_group(0)
            .stdout(Stdio::from(OwnedFd::from(output)))
            .stderr(Stdio::from(OwnedFd::from(writer)))
            .spawn()
            .map_err(|error| format!("Не удалось запустить Waydroid: {error}"))?;
        let log = Arc::default();
        Self::read_log(reader, Arc::clone(&log));
        Ok(Self {
            child: Some(child),
            log,
        })
    }

    fn read_log(input: UnixStream, log: Arc<Mutex<StartupLog>>) {
        thread::spawn(move || {
            for line in BufReader::new(input).lines().map_while(Result::ok) {
                if let Ok(mut log) = log.lock() {
                    let lower = line.trim_end().to_ascii_lowercase();
                    log.concurrent |= lower.contains("session is already running");
                    // The Python client also exits with status zero on a Start
                    // D-Bus timeout. Keep unrelated failures terminal.
                    if lower.ends_with("waydroid container is not listening") {
                        log.no_listener = true;
                    } else if let Some(error) = waydroid_error(&line, "") {
                        log.failure = Some(error.chars().take(350).collect());
                    }
                }
            }
            if let Ok(mut log) = log.lock() {
                log.stream_closed = true;
            }
        });
    }

    pub(super) fn result(&mut self, deadline: Instant) -> Result<StartupState, String> {
        let exited = self
            .child
            .as_mut()
            .expect("session process")
            .try_wait()
            .map_err(|error| format!("Не удалось проверить запуск Waydroid: {error}"))?
            .is_some();
        let log = self.log.lock().map_err(|error| error.to_string())?;
        if let Some(error) = &log.failure {
            return Err(error.clone());
        }
        if !exited || !log.stream_closed || log.concurrent {
            return Ok(StartupState::Waiting);
        }
        let no_listener = log.no_listener;
        drop(log);
        // A competing ordinary Waydroid launcher can hold the session
        // bus name before its Start method makes it visible in status.
        if session_manager_present(deadline)? {
            Ok(StartupState::Waiting)
        } else if no_listener {
            Ok(StartupState::NoListener)
        } else {
            Err("Waydroid завершился до запуска Android.".into())
        }
    }

    pub(super) fn owned_session(&self, deadline: Instant) -> Option<String> {
        let child = self.child.as_ref()?;
        let owner = session_manager_owner(deadline)?;
        let pid = session_lookup(
            "org.freedesktop.DBus.GetConnectionUnixProcessID",
            &owner,
            deadline,
        )
        .ok()?;
        (pid == format!("(uint32 {},)", child.id())).then_some(owner)
    }
}

impl Drop for Startup {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

fn session_lookup(method: &str, name: &str, deadline: Instant) -> Result<String, String> {
    run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            method,
            name,
        ],
        deadline,
    )
}

pub(super) fn session_manager_present(deadline: Instant) -> Result<bool, String> {
    session_lookup(
        "org.freedesktop.DBus.NameHasOwner",
        SESSION_SERVICE,
        deadline,
    )
    .map(|state| state == "(true,)")
}

pub(super) fn session_manager_owner(deadline: Instant) -> Option<String> {
    let response = session_lookup(
        "org.freedesktop.DBus.GetNameOwner",
        SESSION_SERVICE,
        deadline,
    )
    .ok()?;
    let owner = response.strip_prefix("(':")?.strip_suffix("',)")?;
    let (connection, serial) = owner.split_once('.')?;
    connection.parse::<u32>().ok()?;
    serial.parse::<u64>().ok()?;
    Some(format!(":{owner}"))
}

pub(super) fn stop_owned_session(owner: &str, deadline: Instant) -> Result<(), String> {
    // Address the connection we identified. The Waydroid CLI falls back to
    // stopping the container globally when the session manager disappears.
    run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            owner,
            "--object-path",
            "/SessionManager",
            "--method",
            "id.waydro.SessionManager.Stop",
        ],
        deadline,
    )?;
    Ok(())
}

pub(super) fn thaw(deadline: Instant) -> Result<(), String> {
    run(
        "gdbus",
        &[
            "call",
            "--system",
            "--dest",
            "id.waydro.Container",
            "--object-path",
            "/ContainerManager",
            "--method",
            "id.waydro.ContainerManager.Unfreeze",
        ],
        deadline,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_lock_serializes_actions_and_allows_retry() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("waydroid.lock");
        let first = lock_file(&path, Instant::now() + Duration::from_secs(1)).unwrap();
        let second = lock_file(&path, Instant::now() + Duration::from_millis(10)).unwrap_err();
        assert!(second.contains("ещё выполняется"));
        drop(first);
        assert!(lock_file(&path, Instant::now() + Duration::from_secs(1)).is_ok());
    }
}
