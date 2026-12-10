//! Delegate personal GAPPS setup to the system Waydroid initializer.
use super::command::{clean_command, run};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const SERVICE: &str = "id.waydro.Container";
const OBJECT: &str = "/Initializer";
const OWNER: &str = "The name id.waydro.Container is owned by :";
const SIGNAL: &str = "/Initializer: id.waydro.Initializer.";
const CONFIG: &str = "/var/lib/waydroid/waydroid.cfg";
const OFFICIAL_GAPPS: &str = "{'system_channel': 'https://ota.waydro.id/system', \
    'vendor_channel': 'https://ota.waydro.id/vendor', 'system_type': 'GAPPS'}";
const SIGNAL_TIMEOUT: Duration = Duration::from_secs(10);
const START_TIMEOUT: Duration = Duration::from_secs(60);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Owner,
    LostOwner,
    Progress,
    Finished,
    Interrupted,
}

fn event(line: &str) -> Option<Event> {
    if line.starts_with(OWNER) {
        return Some(Event::Owner);
    }
    if line == "The name id.waydro.Container does not have an owner" {
        return Some(Event::LostOwner);
    }
    let (signal, _) = line.strip_prefix(SIGNAL)?.split_once(' ')?;
    match signal {
        "ProgressChanged" => Some(Event::Progress),
        "Finished" => Some(Event::Finished),
        "Interrupted" => Some(Event::Interrupted),
        _ => None,
    }
}

struct Monitor(Child);

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn initialize_or_attach() -> Result<(), String> {
    let api = run(
        "gdbus",
        &[
            "introspect",
            "--system",
            "--dest",
            SERVICE,
            "--object-path",
            OBJECT,
        ],
        Instant::now() + SIGNAL_TIMEOUT,
    )?;
    if !api.contains("interface id.waydro.Initializer {") {
        return Err("Установленный Waydroid не предоставляет системную настройку Android.".into());
    }

    // Keep the listener connected before calling Init: small, cached installs
    // can finish before the command handing the request to Waydroid exits.
    let mut monitor = Monitor(
        clean_command("stdbuf")
            .args([
                "-oL",
                "gdbus",
                "monitor",
                "--system",
                "--dest",
                SERVICE,
                "--object-path",
                OBJECT,
            ])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Не удалось подключиться к мастеру Waydroid: {error}"))?,
    );
    let stdout = monitor
        .0
        .stdout
        .take()
        .ok_or("Недоступен вывод службы Waydroid.")?;
    let (sender, events) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(event) = event(&line)
                && sender.send(event).is_err()
            {
                break;
            }
        }
    });

    let owns_service = events.recv_timeout(SIGNAL_TIMEOUT) == Ok(Event::Owner);
    if !owns_service {
        return Err("Системная служба настройки Waydroid недоступна.".into());
    }

    // The upstream method cancels an earlier download when called again.
    // Once its configuration exists, observe that setup instead of invoking it.
    let attaching = Path::new(CONFIG)
        .try_exists()
        .map_err(|error| format!("Не удалось проверить конфигурацию Waydroid: {error}"))?;
    if !attaching {
        let result = clean_command("gdbus")
            .args([
                "call",
                "--system",
                "--timeout",
                "310",
                "--dest",
                SERVICE,
                "--object-path",
                OBJECT,
                "--method",
                "id.waydro.Initializer.Init",
                OFFICIAL_GAPPS,
            ])
            .output()
            .map_err(|error| format!("Не удалось вызвать настройку Waydroid: {error}"))?;
        if !result.status.success() {
            return Err(format!(
                "Waydroid отклонил запрос настройки. {}",
                String::from_utf8_lossy(&result.stderr).trim(),
            ));
        }
    }

    let deadline = Instant::now() + INSTALL_TIMEOUT;
    let mut await_progress = true;
    loop {
        let timeout = if await_progress && attaching {
            SIGNAL_TIMEOUT
        } else if await_progress {
            START_TIMEOUT
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        match events.recv_timeout(timeout) {
            Ok(Event::Progress) => await_progress = false,
            Ok(Event::Finished) => return Ok(()),
            Ok(Event::Interrupted) => {
                return Err("Waydroid прервал настройку Android. Проверьте сеть и системный журнал Waydroid.".into());
            }
            Ok(Event::LostOwner) | Err(RecvTimeoutError::Disconnected) => {
                return Err("Системная служба Waydroid завершилась во время настройки.".into());
            }
            Ok(Event::Owner) => {}
            Err(RecvTimeoutError::Timeout) if attaching && await_progress => {
                return Err("Найдена незавершённая настройка Waydroid. Проверьте статус или завершите её штатным мастером Waydroid.".into());
            }
            Err(RecvTimeoutError::Timeout) if await_progress => {
                return Err("Waydroid не подтвердил начало установки. Проверьте системный запрос администратора или журнал Waydroid.".into());
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err(
                    "Waydroid ещё не подтвердил завершение установки. Проверьте статус позднее."
                        .into(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_completion_signal_can_finish_setup() {
        assert_eq!(
            event("/Initializer: id.waydro.Initializer.Finished ()"),
            Some(Event::Finished)
        );
        assert_eq!(
            event("/Initializer: id.waydro.Initializer.Interrupted ()"),
            Some(Event::Interrupted)
        );
        assert_eq!(
            event("/Initializer: id.waydro.Initializer.ProgressChanged ('Finished',)"),
            Some(Event::Progress)
        );
        assert_eq!(event("/Other: id.waydro.Initializer.Finished ()"), None);
    }
}
