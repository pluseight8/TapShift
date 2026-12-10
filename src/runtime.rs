//! Waydroid host adapter. Inventory is passive. Only an explicit launch starts a session.
#[cfg(target_os = "linux")]
mod adb;

#[cfg(target_os = "linux")]
mod linux {
    use super::adb;
    use crate::game::BRAWL_STARS;
    use std::{
        env, fs,
        io::{BufRead, BufReader},
        net::Ipv4Addr,
        os::unix::{fs::MetadataExt, process::CommandExt},
        process::{Command, Stdio},
        sync::{Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };

    const CLOCK: &str = "com.android.deskclock";
    const STORE: &str = "com.android.vending";
    const RECHECK: Duration = Duration::from_millis(450);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GameState {
        Missing,
        Play,
        OtherInstaller,
        Unverified,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Availability {
        Stopped,
        Frozen,
        Running { store: bool, game: GameState },
    }

    enum Session {
        Stopped,
        Transitioning,
        Frozen,
        Running { serial: Option<String> },
    }

    fn cli_error(line: &str) -> bool {
        let line = line.to_ascii_lowercase();
        [
            "failed",
            "error:",
            "not initialized",
            "session is stopped",
            "container is not listening",
            "traceback",
            "exception",
        ]
        .iter()
        .any(|needle| line.contains(needle))
    }

    fn run(program: &str, args: &[&str]) -> Result<String, String> {
        let result = Command::new("timeout")
            .args(["--kill-after=1s", "6s", program])
            .args(args)
            .stdin(Stdio::null())
            .env("LC_ALL", "C")
            .env_remove("ADB_SERVER_SOCKET")
            .env_remove("ANDROID_ADB_SERVER_ADDRESS")
            .env_remove("ANDROID_ADB_SERVER_PORT")
            .output()
            .map_err(|error| format!("Не удалось вызвать GNU timeout: {error}"))?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        if program == "waydroid" {
            if stdout.lines().chain(stderr.lines()).any(|line| {
                line.to_ascii_lowercase()
                    .contains("waydroid is not initialized")
            }) {
                return Err("Среда Waydroid не инициализирована.".into());
            }
            if let Some(error) = stderr.lines().find(|line| cli_error(line)) {
                return Err(format!("Waydroid: {error}"));
            }
        }
        match result.status.code() {
            Some(0) => Ok(stdout.trim().to_owned()),
            Some(124 | 137) | None => Err(format!(
                "{program}: время ожидания истекло или процесс прерван"
            )),
            Some(127) => Err(format!("{program} отсутствует в PATH")),
            _ => Err(format!(
                "{program}: {} ({})",
                stderr.lines().next().unwrap_or("ошибка выполнения"),
                result.status
            )),
        }
    }

    fn field<'a>(output: &'a str, name: &str) -> Option<&'a str> {
        output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| (key.trim() == name).then(|| value.trim()))
    }

    fn parse_session(status: &str, uid: u32) -> Result<Session, String> {
        match field(status, "Session") {
            Some("STOPPED") => return Ok(Session::Stopped),
            Some("RUNNING") => {}
            _ => return Err("Waydroid не сообщил состояние сессии".into()),
        }
        let owner = field(status, "Session user")
            .and_then(|v| v.strip_suffix(')')?.rsplit_once('(')?.1.parse::<u32>().ok());
        if owner != Some(uid) {
            return Err(
                "Waydroid не подтвердил принадлежность сессии текущему пользователю".into(),
            );
        }
        match field(status, "Container") {
            Some("FROZEN") => Ok(Session::Frozen),
            Some("STARTING" | "STOPPING" | "STOPPED" | "THAWED" | "FREEZING" | "ABORTING") => {
                Ok(Session::Transitioning)
            }
            Some("RUNNING") => {
                let serial = field(status, "IP address")
                    .and_then(|s| s.parse::<Ipv4Addr>().ok())
                    .map(|ip| format!("{ip}:5555"));
                Ok(Session::Running { serial })
            }
            other => Err(format!(
                "Контейнер Waydroid ещё не готов ({})",
                other.unwrap_or("нет состояния")
            )),
        }
    }

    fn session() -> Result<Session, String> {
        let uid = fs::metadata("/proc/self").map_err(|e| e.to_string())?.uid();
        parse_session(&run("waydroid", &["status"])?, uid)
    }

    fn apps() -> Result<String, String> {
        let apps = run("waydroid", &["app", "list"])?;
        if !apps.lines().any(|line| line.starts_with("packageName:")) {
            return Err("Waydroid не вернул список запускаемых приложений".into());
        }
        Ok(apps)
    }

    fn listed(apps: &str, package: &str) -> bool {
        apps.lines()
            .filter_map(|line| line.strip_prefix("packageName:"))
            .any(|value| value.trim() == package)
    }

    fn game_state(present: bool, installer: Option<&str>) -> GameState {
        match (present, installer) {
            (false, _) => GameState::Missing,
            (true, Some(STORE)) => GameState::Play,
            (true, Some(_)) => GameState::OtherInstaller,
            (true, None) => GameState::Unverified,
        }
    }

    fn inventory(apps: &str, serial: Option<&str>) -> Availability {
        let game = listed(apps, BRAWL_STARS.package);
        let installer = if game {
            serial.and_then(|s| adb::installer(s, BRAWL_STARS.package))
        } else {
            None
        };
        Availability::Running {
            store: listed(apps, STORE),
            game: game_state(game, installer.as_deref()),
        }
    }

    pub fn availability() -> Result<Availability, String> {
        match session()? {
            Session::Stopped => Ok(Availability::Stopped),
            Session::Transitioning => Err("Среда Waydroid меняет состояние.".into()),
            Session::Frozen => Ok(Availability::Frozen),
            Session::Running { serial } => Ok(inventory(&ready_packages()?, serial.as_deref())),
        }
    }

    pub fn report() -> String {
        let host = format!("Linux {}", env::consts::ARCH);
        let version = match run("waydroid", &["--version"]) {
            Ok(v) => v,
            Err(e) => return format!("{host}\n{e}"),
        };
        let state = match availability() {
            Ok(Availability::Stopped) => "сессия остановлена".into(),
            Ok(Availability::Frozen) => "контейнер приостановлен".into(),
            Ok(Availability::Running { store, game }) => format!(
                "сессия и контейнер RUNNING · Google Play: {} · Brawl Stars: {}",
                if store {
                    "найден"
                } else {
                    "отсутствует"
                },
                match game {
                    GameState::Missing => "отсутствует",
                    GameState::Play => "установщик Google Play",
                    GameState::OtherInstaller => "другой установщик",
                    GameState::Unverified => "установщик неизвестен",
                }
            ),
            Err(e) => e,
        };
        format!("{host} · Waydroid {version}\n{state}")
    }

    // The session manager is a foreground service and must outlive TapShift. Reap
    // its process on exit. Keep one line of diagnostics even for a zero exit code.
    fn start_session() -> Result<(), String> {
        let mut child = Command::new("waydroid")
            .args(["session", "start"])
            .env("LC_ALL", "C")
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let last = Arc::new(Mutex::new(String::new()));
        let log = Arc::clone(&last);
        let stderr = child.stderr.take().expect("piped session stderr");
        let (exit, result) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Ok(mut log) = log.lock() {
                    *log = line.chars().take(350).collect();
                }
            }
            let _ = exit.send(child.wait());
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match session() {
                Ok(Session::Running { .. } | Session::Frozen) => return Ok(()),
                Ok(Session::Stopped | Session::Transitioning) => {}
                Err(error) => return Err(error),
            }
            let expired = Instant::now() >= deadline;
            if result.try_recv().is_ok() || expired {
                let detail = last.lock().map(|line| line.clone()).unwrap_or_default();
                // A concurrent instance may own the session name before the container
                // service publishes its UID and running state. Let that start finish.
                if expired || !detail.to_ascii_lowercase().contains("already running") {
                    return Err(format!("Waydroid не подтвердил запуск сессии. {detail}"));
                }
            }
            thread::sleep(RECHECK);
        }
    }

    fn ready_apps() -> Result<(String, Option<String>), String> {
        let initial = session()?;
        let cold = matches!(initial, Session::Stopped | Session::Transitioning);
        if matches!(initial, Session::Stopped) {
            start_session()?;
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match session()? {
                Session::Stopped if !cold => return Err("Сессия Waydroid остановлена".into()),
                Session::Stopped | Session::Transitioning => {}
                Session::Frozen => {
                    // The same documented container service method used by `waydroid app launch`.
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
                    )?;
                }
                Session::Running { serial } => match ready_packages() {
                    Ok(list) => return Ok((list, serial)),
                    Err(error) if Instant::now() >= deadline => return Err(error),
                    Err(_) => {}
                },
            }
            if Instant::now() >= deadline {
                return Err("Waydroid не подтвердил готовность Android".into());
            }
            thread::sleep(RECHECK);
        }
    }

    fn ready_packages() -> Result<String, String> {
        if run("waydroid", &["prop", "get", "sys.boot_completed"])? != "1" {
            return Err("Android ещё загружается.".into());
        }
        apps()
    }

    fn launch_package(package: &str) -> Result<(), String> {
        if !matches!(session()?, Session::Running { .. } | Session::Frozen) {
            return Err("Сессия Waydroid остановлена".into());
        }
        run("waydroid", &["app", "launch", package])?;
        if run("waydroid", &["prop", "get", "waydroid.active_apps"])? != package {
            return Err(format!("Waydroid не подтвердил выбор окна {package}"));
        }
        Ok(())
    }

    pub fn open_store() -> Result<(), String> {
        let (list, _) = ready_apps()?;
        if !listed(&list, STORE) {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        launch_package(STORE)
    }

    pub fn launch_game() -> Result<(), String> {
        let (list, serial) = ready_apps()?;
        match inventory(&list, serial.as_deref()) {
            Availability::Running { store: false, .. } => {
                Err("В этой среде Waydroid нет запускаемого Google Play.".into())
            }
            Availability::Running {
                game: GameState::OtherInstaller,
                ..
            } => {
                Err("Android указал другого установщика Brawl Stars. Откройте Google Play.".into())
            }
            Availability::Running {
                game: GameState::Missing,
                ..
            } => Err("Brawl Stars отсутствует. Установите игру через Google Play.".into()),
            Availability::Running {
                game: GameState::Play | GameState::Unverified,
                ..
            } => launch_package(BRAWL_STARS.package),
            _ => Err("Android ещё не готов.".into()),
        }
    }

    fn vanilla_channel(ota: &str) -> bool {
        ota.strip_prefix("https://ota.waydro.id/system/lineage/waydroid_")
            .and_then(|s| s.strip_suffix("/VANILLA.json"))
            .is_some_and(|s| matches!(s, "x86_64" | "x86" | "arm64" | "arm"))
    }

    pub fn run_probe() -> Result<String, String> {
        let (list, serial) = ready_apps()?;
        if !vanilla_channel(&run("waydroid", &["prop", "get", "waydroid.system_ota"])?) {
            return Err("Проба рассчитана на официальный стенд Waydroid VANILLA".into());
        }
        if listed(&list, STORE) || !listed(&list, CLOCK) {
            return Err("Для пробы нужен образ VANILLA с системными часами".into());
        }
        if run(
            "waydroid",
            &["prop", "get", "persist.waydroid.multi_windows"],
        )? != "true"
        {
            return Err("Для пробы требуется режим отдельных окон Waydroid".into());
        }
        launch_package(CLOCK)?;
        if let Some(transport) = serial.as_deref().and_then(adb::connected_transport) {
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let dump = run(
                    "adb",
                    &[
                        "-t",
                        &transport,
                        "shell",
                        "dumpsys",
                        "activity",
                        "activities",
                    ],
                )?;
                if dump.lines().any(|line| {
                    (line.contains("mResumedActivity") || line.contains("topResumedActivity"))
                        && line.contains(" com.android.deskclock/")
                }) {
                    return Ok(
                        "Android подтвердил активное окно часов. Waydroid принял запрос запуска."
                            .into(),
                    );
                }
                if Instant::now() >= deadline {
                    return Err("Android не подтвердил активность системных часов.".into());
                }
                thread::sleep(RECHECK);
            }
        }
        Ok("Waydroid принял запрос и выбрал окно часов. Активность Android через ADB не проверялась.".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn checks_session_owner_and_keeps_passive_frozen_state() {
            let status = "Session: RUNNING\nSession user: alice(1000)\nContainer: FROZEN\n";
            assert!(matches!(parse_session(status, 1000), Ok(Session::Frozen)));
            assert!(parse_session(status, 1001).is_err());
            assert!(matches!(
                parse_session(&status.replace("FROZEN", "STARTING"), 1000),
                Ok(Session::Transitioning)
            ));
            assert!(matches!(
                parse_session(&status.replace("FROZEN", "RUNNING"), 1000),
                Ok(Session::Running { serial: None })
            ));
            assert!(matches!(
                parse_session("Session: STOPPED", 1000),
                Ok(Session::Stopped)
            ));
        }

        #[test]
        fn uses_exact_launchable_packages_and_reports_provenance_separately() {
            let list = "Name: Brawl Stars\npackageName: com.supercell.brawlstars.extra\npackageName: com.android.vending\ncategories:";
            assert!(!listed(list, BRAWL_STARS.package));
            assert!(listed(list, STORE));
            assert_eq!(game_state(true, None), GameState::Unverified);
            assert_eq!(game_state(true, Some(STORE)), GameState::Play);
            assert_eq!(
                game_state(true, Some("com.android.shell")),
                GameState::OtherInstaller
            );
            assert_eq!(game_state(false, Some(STORE)), GameState::Missing);
        }

        #[test]
        fn detects_waydroid_failure_reported_with_success_exit_code() {
            assert!(cli_error("[17:12:34] Failed to access IPlatform service"));
            assert!(cli_error("[17:12:34] WayDroid session is stopped"));
            assert!(!cli_error("[gbinder] Service manager appeared"));
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{
    Availability, GameState, availability, launch_game, open_store, report, run_probe,
};

#[cfg(not(target_os = "linux"))]
pub fn report() -> String {
    format!(
        "Проба Waydroid доступна на Linux. Текущая ОС — {}.",
        std::env::consts::OS
    )
}

#[cfg(not(target_os = "linux"))]
pub fn run_probe() -> Result<String, String> {
    Err(report())
}
