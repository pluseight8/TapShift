use std::{
    ffi::OsStr,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(6);
pub(super) const UNINITIALIZED_STATUS: &str = "Waydroid is not initialized, run \"waydroid init\"";

pub(super) fn clean_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").stdin(Stdio::null());
    command
}

pub(super) fn waydroid_command(executable: &str) -> Result<Command, String> {
    let mut command = clean_command(executable);
    if let Some(data) = super::waydroid_profile::active_data_home()? {
        command.env("XDG_DATA_HOME", data);
    }
    Ok(command)
}

pub(super) fn run(program: &str, args: &[&str], deadline: Instant) -> Result<String, String> {
    let budget = deadline
        .saturating_duration_since(Instant::now())
        .min(COMMAND_TIMEOUT);
    if budget.is_zero() {
        return Err(format!("{program}: время ожидания истекло."));
    }

    // Send SIGKILL at the deadline, including to child processes in the command group.
    let mut timeout = if program == "waydroid" {
        waydroid_command("timeout")?
    } else {
        clean_command("timeout")
    };
    let result = timeout
        .args([
            "--signal=KILL",
            &format!("{:.3}s", budget.as_secs_f64().max(0.001)),
            program,
        ])
        .args(args)
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "Для запуска Android требуется GNU timeout (coreutils).".into()
            } else {
                format!("Не удалось вызвать GNU timeout: {error}")
            }
        })?;

    let stdout = String::from_utf8_lossy(&result.stdout);
    let stderr = String::from_utf8_lossy(&result.stderr);
    match result.status.code() {
        Some(124 | 137) | None => Err(format!(
            "{program}: время ожидания истекло или процесс прерван."
        )),
        Some(127) => Err(format!(
            "Не найден {program}. Проверьте, что он установлен."
        )),
        Some(0) if program != "waydroid" => Ok(stdout.trim().to_owned()),
        Some(0) if args == ["status"] && stdout.trim() == UNINITIALIZED_STATUS => {
            Ok(UNINITIALIZED_STATUS.into())
        }
        status => {
            // Waydroid sends its own Python logging messages to stdout. Some
            // commands still return 0 when a Binder or D-Bus operation fails.
            if program == "waydroid"
                && let Some(error) = waydroid_error(&stdout, &stderr)
            {
                return Err(error);
            }
            if status == Some(0) {
                return Ok(stdout.trim().to_owned());
            }
            let detail = stderr
                .lines()
                .chain(stdout.lines())
                .find(|line| !line.trim().is_empty())
                .unwrap_or("ошибка выполнения");
            Err(format!("{program}: {detail} ({})", result.status))
        }
    }
}

pub(super) fn waydroid_error(stdout: &str, stderr: &str) -> Option<String> {
    stdout.lines().chain(stderr.lines()).find_map(|line| {
        let line = line.trim();
        let message = line
            .split_once("] ")
            .filter(|(prefix, _)| {
                prefix.starts_with('[')
                    && prefix.len() == 9
                    && prefix[1..].bytes().all(|c| c.is_ascii_digit() || c == b':')
            })
            .map_or(line, |(_, message)| message);
        let lower = message.to_ascii_lowercase();

        if lower.starts_with("waydroid is not initialized") {
            return Some("Среда Waydroid не инициализирована.".into());
        }
        if lower.starts_with("wayland socket") || lower.starts_with("xdg_runtime_dir is not set") {
            return Some("Для запуска Android нужна активная графическая сессия Wayland.".into());
        }
        if lower.contains("container is not listening")
            || lower.contains("org.freedesktop.dbus.error.serviceunknown")
        {
            return Some("Системная служба Waydroid недоступна.".into());
        }
        if lower == "oserror: container failed to start" {
            return Some("Waydroid не смог запустить контейнер Android.".into());
        }
        if lower == "failed to unfreeze container. trying to launch anyways..." {
            return None;
        }
        [
            "error:",
            "failed ",
            "sending reply failed",
            "waydroid session is stopped",
            "traceback",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        .then(|| format!("Waydroid: {message}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_actual_waydroid_failure_and_ignores_package_labels() {
        assert_eq!(
            waydroid_error("[17:12:34] Failed to access IPlatform service", ""),
            Some("Waydroid: Failed to access IPlatform service".into())
        );
        assert_eq!(
            waydroid_error("", "[17:12:34] WayDroid session is stopped"),
            Some("Waydroid: WayDroid session is stopped".into())
        );
        assert_eq!(
            waydroid_error("Name: Error: Something Failed\npackageName: com.clock", ""),
            None
        );
        assert!(waydroid_error("[gbinder] Service manager appeared", "").is_none());
        assert!(
            waydroid_error(
                "[17:12:34] Failed to unfreeze container. Trying to launch anyways...",
                ""
            )
            .is_none()
        );
    }

    #[test]
    fn bounds_cli_wait_by_the_request_deadline() {
        let start = Instant::now();
        let result = run("sh", &["-c", "sleep 30"], start + Duration::from_millis(50));
        assert!(result.unwrap_err().contains("время ожидания истекло"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
