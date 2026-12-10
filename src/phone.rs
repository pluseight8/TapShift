//! A USB-connected phone runs Android apps and supplies a display stream.
mod process;
mod tools;

use crate::game::BRAWL_STARS;
use process::{command, detail, output, run, spawn};
use std::{
    process::Child,
    sync::{Mutex, MutexGuard},
    thread,
    time::Duration,
};
use tempfile::NamedTempFile;
use tools::Tools;

const STORE: &str = "com.android.vending";
const QUERY: Duration = Duration::from_secs(8);
const START: Duration = Duration::from_secs(15);

#[derive(Debug, PartialEq, Eq)]
pub enum GameState {
    Uninstalled,
    FromPlay,
    OtherSource,
    UnknownSource,
}

pub enum Availability {
    NeedsTools(String),
    Connected { store: bool, game: GameState },
}

struct Device<'a> {
    tools: &'a Tools,
    serial: String,
    transport: String,
    user: String,
}

struct Mirror {
    child: Child,
    serial: String,
    log: NamedTempFile,
}

static MIRROR: Mutex<Option<Mirror>> = Mutex::new(None);

pub fn prepare() -> Result<(), String> {
    tools::prepare().map(|_| ())
}

fn adb(tools: &Tools, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = command(&tools.adb);
    cmd.args(args);
    run(cmd, timeout)
}

fn selection_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("unauthorized") {
        "Разблокируйте телефон и подтвердите запрос USB-отладки.".into()
    } else if lower.contains("more than one") {
        "Оставьте подключённым один Android по USB.".into()
    } else if lower.contains("no permissions") {
        "У системы нет доступа к Android по USB. Проверьте драйвер или правила udev.".into()
    } else if lower.contains("no devices") || lower.contains("device not found") {
        "Подключите телефон кабелем для передачи данных и включите USB-отладку.".into()
    } else {
        format!("Android по USB недоступен. {error}")
    }
}

fn authorized_transport(list: &str, expected: &str) -> Result<String, String> {
    let mut matches = list.lines().filter_map(|line| {
        let mut row = line.split_ascii_whitespace();
        (row.next()? == expected).then_some(row)
    });
    let mut fields = matches
        .next()
        .ok_or("USB-устройство отключилось. Повторите проверку.")?;
    if matches.next().is_some() {
        return Err("ADB вернул несколько подключений с одним идентификатором.".into());
    }
    match fields.next() {
        Some("device") => fields
            .find_map(|field| field.strip_prefix("transport_id:"))
            .filter(|value| value.parse::<u64>().is_ok_and(|number| number > 0))
            .map(str::to_owned)
            .ok_or_else(|| "ADB не сообщил идентификатор USB-подключения.".into()),
        Some("unauthorized") => Err(selection_error("unauthorized")),
        Some("no") => Err(selection_error("no permissions")),
        _ => Err("Телефон пока не готов к USB-подключению. Разблокируйте его.".into()),
    }
}

impl<'a> Device<'a> {
    fn connect(tools: &'a Tools) -> Result<Self, String> {
        // ADB resolves -d to a single USB transport itself. A serial's format
        // or a model name alone would not prove it came from that transport.
        let response =
            adb(tools, &["-d", "get-serialno"], QUERY).map_err(|error| selection_error(&error))?;
        let serial = response
            .lines()
            .last()
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && *value != "unknown"
                    && !value.starts_with('-')
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            })
            .ok_or("ADB не определил единственное USB-устройство.")?
            .to_owned();
        let devices = adb(tools, &["devices", "-l"], QUERY)?;
        let transport = authorized_transport(&devices, &serial)?;
        let active_user = adb(
            tools,
            &[
                "-t",
                &transport,
                "shell",
                "cmd",
                "activity",
                "get-current-user",
            ],
            QUERY,
        )?;
        let user = active_user.trim();
        if user.parse::<u32>().is_err() {
            return Err("Не удалось определить активного пользователя Android.".into());
        }
        Ok(Self {
            tools,
            serial,
            transport,
            user: user.into(),
        })
    }

    fn shell(&self, arguments: &[&str], timeout: Duration) -> Result<String, String> {
        let mut args = vec!["-t", self.transport.as_str(), "shell"];
        args.extend_from_slice(arguments);
        adb(self.tools, &args, timeout)
    }

    fn packages(&self, package: &str) -> Result<String, String> {
        self.shell(
            &[
                "pm", "list", "packages", "-e", "-i", "--user", &self.user, package,
            ],
            QUERY,
        )
    }

    fn has_play(&self) -> Result<bool, String> {
        Ok(package_installer(&self.packages(STORE)?, STORE).is_some())
    }

    fn game_state(&self) -> Result<GameState, String> {
        Ok(game_state(&self.packages(BRAWL_STARS.package)?))
    }

    fn open(&self, intent: &[&str], package: &str) -> Result<(), String> {
        let mut args = vec!["am", "start", "-W", "--user", &self.user];
        args.extend_from_slice(intent);
        args.extend(["-p", package]);
        let response = self.shell(&args, START)?;
        if started_activity(&response, package) {
            Ok(())
        } else {
            Err(detail(
                &response,
                "Android не подтвердил открытие приложения. Проверьте экран телефона.",
            ))
        }
    }
}

fn package_installer<'a>(list: &'a str, package: &str) -> Option<Option<&'a str>> {
    list.lines().find_map(|line| {
        let mut parts = line.split_ascii_whitespace();
        if parts.next()?.strip_prefix("package:")? != package {
            return None;
        }
        Some(
            parts
                .next()
                .and_then(|value| value.strip_prefix("installer="))
                .filter(|value| !value.is_empty() && *value != "null"),
        )
    })
}

fn game_state(list: &str) -> GameState {
    match package_installer(list, BRAWL_STARS.package) {
        Some(Some(STORE)) => GameState::FromPlay,
        Some(Some(_)) => GameState::OtherSource,
        Some(None) => GameState::UnknownSource,
        None => GameState::Uninstalled,
    }
}

fn started_activity(output: &str, package: &str) -> bool {
    output.lines().any(|line| line.trim() == "Status: ok")
        && output.lines().any(|line| {
            line.trim_start()
                .strip_prefix("Activity:")
                .and_then(|value| value.trim().split_once('/'))
                .is_some_and(|(app, activity)| app == package && !activity.is_empty())
        })
}

pub fn availability() -> Result<Availability, String> {
    let tools = match tools::find() {
        Ok(tools) => tools,
        Err(reason) => return Ok(Availability::NeedsTools(reason)),
    };
    let device = Device::connect(&tools)?;
    let store = device.has_play()?;
    let game = device.game_state()?;
    Ok(Availability::Connected { store, game })
}

fn mirror() -> Result<MutexGuard<'static, Option<Mirror>>, String> {
    MIRROR
        .lock()
        .map_err(|_| "Окно телефона недоступно.".into())
}

pub fn poll_mirror() -> Option<Result<(), String>> {
    let mut slot = MIRROR.try_lock().ok()?;
    let session = slot.as_mut()?;
    let exited = match session.child.try_wait() {
        Ok(None) => return None,
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(status)) => Err(detail(
            &output(&mut session.log).unwrap_or_default(),
            &format!("Трансляция завершилась с ошибкой ({status})."),
        )),
        Err(error) => Err(format!("Не удалось проверить трансляцию. {error}")),
    };
    *slot = None;
    Some(exited)
}

pub fn close_mirror() {
    if let Ok(mut slot) = MIRROR.try_lock()
        && let Some(mut session) = slot.take()
    {
        let _ = session.child.kill();
        let _ = session.child.wait();
    }
}

pub fn open_store() -> Result<(), String> {
    let mut mirror = mirror()?;
    if let Some(session) = mirror.as_mut()
        && session
            .child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_none()
    {
        return Err("Закройте окно трансляции перед входом в Google Play.".into());
    }
    *mirror = None;
    let tools = tools::find()?;
    let device = Device::connect(&tools)?;
    if !device.has_play()? {
        return Err("На телефоне нет доступного приложения Google Play.".into());
    }
    let url = format!("market://details?id={}", BRAWL_STARS.package);
    device.open(&["-a", "android.intent.action.VIEW", "-d", &url], STORE)
}

pub fn launch() -> Result<(), String> {
    let mut mirror = mirror()?;
    let tools = tools::find()?;
    let device = Device::connect(&tools)?;
    let existing = match mirror.as_mut() {
        Some(session) => match session
            .child
            .try_wait()
            .map_err(|error| error.to_string())?
        {
            Some(_) => false,
            None if session.serial == device.serial => true,
            None => return Err("Сначала закройте окно другого телефона.".into()),
        },
        None => false,
    };
    if !device.has_play()? {
        return Err("На телефоне нет доступного приложения Google Play.".into());
    }
    match device.game_state()? {
        GameState::FromPlay => {}
        GameState::Uninstalled => {
            return Err("Установите игру через Google Play на телефоне.".into());
        }
        GameState::OtherSource => {
            return Err(
                "Android сообщает другой источник установки. Нужна версия из Google Play.".into(),
            );
        }
        GameState::UnknownSource => {
            return Err("Android не подтвердил установку игры через Google Play.".into());
        }
    }
    device.open(
        &[
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
        ],
        BRAWL_STARS.package,
    )?;
    if !existing {
        *mirror = Some(launch_mirror(&device)?);
    }
    Ok(())
}

fn launch_mirror(device: &Device<'_>) -> Result<Mirror, String> {
    let mut cmd = command(&device.tools.scrcpy);
    cmd.env("ADB", &device.tools.adb)
        .env("SCRCPY_SERVER_PATH", &device.tools.server)
        .arg("--serial")
        .arg(&device.serial)
        .args([
            "--no-control",
            "--no-clipboard-autosync",
            "--no-power-on",
            "--audio-codec=aac",
            "--hwdec=auto",
            "--max-size=1920",
            "--max-fps=120",
            "--video-buffer=0",
            "--window-title=TapShift — Android USB",
        ]);
    let (mut child, mut log) =
        spawn(cmd).map_err(|error| format!("Не удалось открыть трансляцию. {error}"))?;
    // Major startup errors exit promptly. scrcpy buffers its informational
    // logs when redirected, so a live process cannot stand in for a frame.
    thread::sleep(Duration::from_millis(750));
    match child.try_wait() {
        Ok(None) => Ok(Mirror {
            child,
            serial: device.serial.clone(),
            log,
        }),
        Ok(Some(_)) => Err(detail(
            &output(&mut log).unwrap_or_default(),
            "Android открыл приложение. Процесс трансляции завершился при запуске.",
        )),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("Не удалось проверить запуск трансляции. {error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_exact_package_and_distinguishes_install_source() {
        assert_eq!(
            game_state("package:com.supercell.brawlstars.extra installer=com.android.vending"),
            GameState::Uninstalled
        );
        assert_eq!(
            game_state("package:com.supercell.brawlstars installer=null"),
            GameState::UnknownSource
        );
        assert_eq!(
            game_state("package:com.supercell.brawlstars installer=com.android.shell"),
            GameState::OtherSource
        );
        assert_eq!(
            game_state("package:com.supercell.brawlstars installer=com.android.vending"),
            GameState::FromPlay
        );
    }

    #[test]
    fn binds_the_exact_device_transport_and_reports_authorization() {
        let list = "List of devices attached\nemulator-5554 device transport_id:5\nAB unauthorized usb:1-1 transport_id:4\nABC device transport_id:6\n";
        assert_eq!(authorized_transport(list, "ABC").unwrap(), "6");
        assert!(
            authorized_transport(list, "AB")
                .unwrap_err()
                .contains("USB-отладки")
        );
        assert!(authorized_transport(list, "X").is_err());
        assert!(authorized_transport(&format!("{list}ABC offline\n"), "ABC").is_err());
    }

    #[test]
    fn requires_android_to_acknowledge_the_exact_package() {
        let reply = "Status: ok\nActivity: com.supercell.brawlstars/.Main\n";
        assert!(started_activity(reply, BRAWL_STARS.package));
        assert!(!started_activity(reply, STORE));
        assert!(!started_activity(
            &reply.replace("ok", "timeout"),
            BRAWL_STARS.package
        ));
    }
}
