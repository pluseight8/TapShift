use std::{
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

pub(super) fn command(path: &Path) -> Command {
    let mut command = Command::new(path);
    if let Some(directory) = path.parent().filter(|directory| directory.is_absolute()) {
        command.current_dir(directory);
    }
    command
        .env_remove("ANDROID_SERIAL")
        .env_remove("ADB_SERVER_SOCKET")
        .env_remove("ANDROID_ADB_SERVER_ADDRESS")
        .env_remove("ANDROID_ADB_SERVER_PORT")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub(super) fn spawn(mut command: Command) -> io::Result<(Child, NamedTempFile)> {
    let log = NamedTempFile::new()?;
    // Keep an independent read cursor while the child writes both streams.
    let sink = log.reopen()?;
    let child = command
        .stdout(Stdio::from(sink.try_clone()?))
        .stderr(Stdio::from(sink))
        .spawn()?;
    Ok((child, log))
}

pub(super) fn output(log: &mut NamedTempFile) -> io::Result<String> {
    let mut bytes = Vec::new();
    log.seek(SeekFrom::Start(0))?;
    log.take(128 * 1024).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn run(command: Command, timeout: Duration) -> Result<String, String> {
    let (mut child, mut log) = spawn(command).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let log = output(&mut log).map_err(|error| error.to_string())?;
                return if status.success() {
                    Ok(log)
                } else {
                    Err(detail(&log, &format!("Ошибка процесса ({status}).")))
                };
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let log = output(&mut log).unwrap_or_default();
                return Err(detail(&log, "Истекло время ожидания Android."));
            }
        }
    }
}

pub(super) fn detail(log: &str, fallback: &str) -> String {
    let errors = log.lines().rev().find(|line| {
        let line = line.trim();
        line.starts_with("ERROR:")
            || line.starts_with("[server] ERROR:")
            || line.starts_with("adb:")
            || line.starts_with("error:")
            || line.starts_with("Error")
    });
    errors.map_or_else(
        || fallback.to_owned(),
        |line| line.trim().chars().take(400).collect(),
    )
}
