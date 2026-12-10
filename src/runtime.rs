//! Waydroid host adapter. Inventory is passive. Only an explicit launch starts a session.
#[cfg(target_os = "linux")]
mod adb;

#[cfg(target_os = "linux")]
mod command;

#[cfg(target_os = "linux")]
mod lifecycle;

#[cfg(target_os = "linux")]
mod linux {
    use super::{
        adb,
        command::run,
        lifecycle::{Startup, lock_launcher, pause, session_manager_present, thaw, uid},
    };
    use crate::game::BRAWL_STARS;
    use std::{
        env,
        fs::File,
        net::Ipv4Addr,
        time::{Duration, Instant},
    };

    const CLOCK: &str = "com.android.deskclock";
    const STORE: &str = "com.android.vending";
    const READY_TIMEOUT: Duration = Duration::from_secs(60);
    const INSPECT_TIMEOUT: Duration = Duration::from_secs(12);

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

    fn session(deadline: Instant) -> Result<Session, String> {
        snapshot(&run("waydroid", &["status"], deadline)?)
    }

    fn snapshot(status: &str) -> Result<Session, String> {
        parse_session(status, uid()?)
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

    fn inventory(apps: &str, serial: Option<&str>, deadline: Instant) -> Availability {
        let game = listed(apps, BRAWL_STARS.package);
        let installer = if game {
            serial.and_then(|s| adb::installer(s, BRAWL_STARS.package, deadline))
        } else {
            None
        };
        Availability::Running {
            store: listed(apps, STORE),
            game: game_state(game, installer.as_deref()),
        }
    }

    pub fn availability() -> Result<Availability, String> {
        let deadline = Instant::now() + INSPECT_TIMEOUT;
        match session(deadline)? {
            Session::Stopped => Ok(Availability::Stopped),
            Session::Transitioning => Err("Среда Waydroid меняет состояние.".into()),
            Session::Frozen => Ok(Availability::Frozen),
            Session::Running { serial } => Ok(inventory(
                &ready_packages(deadline)?,
                serial.as_deref(),
                deadline,
            )),
        }
    }

    pub fn report() -> String {
        let host = format!("Linux {}", env::consts::ARCH);
        let version = match run("waydroid", &["--version"], Instant::now() + INSPECT_TIMEOUT) {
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

    fn ready_apps(deadline: Instant) -> Result<(String, Option<String>), String> {
        let mut startup: Option<Startup> = None;
        let mut starting = false;
        let mut thawed = false;
        let mut last_error = "Waydroid не подтвердил готовность Android.".to_owned();
        while Instant::now() < deadline {
            let status = match run("waydroid", &["status"], deadline) {
                Ok(status) => snapshot(&status)?,
                Err(error) if starting => {
                    if let Some(startup) = &mut startup {
                        startup.result(deadline)?;
                    }
                    last_error = error;
                    pause(deadline);
                    continue;
                }
                Err(error) => return Err(error),
            };
            match status {
                Session::Stopped => {
                    if let Some(startup) = &mut startup {
                        startup.result(deadline)?;
                    } else if !session_manager_present(deadline)? {
                        startup = Some(Startup::spawn()?);
                    }
                    starting = true;
                }
                Session::Transitioning => starting = true,
                Session::Frozen if !thawed => {
                    thaw(deadline)?;
                    thawed = true;
                }
                Session::Frozen => {}
                Session::Running { serial } => match ready_packages(deadline) {
                    Ok(list) => return Ok((list, serial)),
                    Err(error) => {
                        starting = true;
                        last_error = error;
                    }
                },
            }
            pause(deadline);
        }
        Err(last_error)
    }

    fn ready_packages(deadline: Instant) -> Result<String, String> {
        if run("waydroid", &["prop", "get", "sys.boot_completed"], deadline)? != "1" {
            return Err("Android ещё загружается.".into());
        }
        // Boot readiness is separate from inventory. An image without any
        // enabled launcher activities may legitimately return an empty list.
        run("waydroid", &["app", "list"], deadline)
    }

    fn launch_package(package: &str, deadline: Instant) -> Result<(), String> {
        if !matches!(
            session(deadline)?,
            Session::Running { .. } | Session::Frozen
        ) {
            return Err("Сессия Waydroid остановлена.".into());
        }
        run("waydroid", &["app", "launch", package], deadline)?;
        if run(
            "waydroid",
            &["prop", "get", "waydroid.active_apps"],
            deadline,
        )? != package
        {
            return Err(format!("Waydroid не подтвердил выбор окна {package}."));
        }
        Ok(())
    }

    fn action() -> Result<(Instant, File), String> {
        let deadline = Instant::now() + READY_TIMEOUT;
        let lock = lock_launcher(deadline)?;
        Ok((deadline, lock))
    }

    pub fn open_store() -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let (list, _) = ready_apps(deadline)?;
        if !listed(&list, STORE) {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        launch_package(STORE, deadline)
    }

    pub fn launch_game() -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let (list, serial) = ready_apps(deadline)?;
        match inventory(&list, serial.as_deref(), deadline) {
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
            } => launch_package(BRAWL_STARS.package, deadline),
            _ => Err("Android ещё не готов.".into()),
        }
    }

    fn vanilla_channel(ota: &str) -> bool {
        ota.strip_prefix("https://ota.waydro.id/system/lineage/waydroid_")
            .and_then(|s| s.strip_suffix("/VANILLA.json"))
            .is_some_and(|s| matches!(s, "x86_64" | "x86" | "arm64" | "arm"))
    }

    pub fn run_probe() -> Result<String, String> {
        let (deadline, _lock) = action()?;
        let (list, serial) = ready_apps(deadline)?;
        if !vanilla_channel(&run(
            "waydroid",
            &["prop", "get", "waydroid.system_ota"],
            deadline,
        )?) {
            return Err("Проба рассчитана на официальный стенд Waydroid VANILLA".into());
        }
        if listed(&list, STORE) || !listed(&list, CLOCK) {
            return Err("Для пробы нужен образ VANILLA с системными часами".into());
        }
        if run(
            "waydroid",
            &["prop", "get", "persist.waydroid.multi_windows"],
            deadline,
        )? != "true"
        {
            return Err("Для пробы требуется режим отдельных окон Waydroid".into());
        }
        launch_package(CLOCK, deadline)?;
        if let Some(transport) = serial
            .as_deref()
            .and_then(|serial| adb::connected_transport(serial, deadline))
        {
            let deadline = deadline.min(Instant::now() + Duration::from_secs(4));
            loop {
                let dump = adb::shell(&transport, "dumpsys activity activities", deadline)
                    .map_err(|error| {
                        format!("Не удалось прочитать состояние часов через ADB: {error}")
                    })?;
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
                pause(deadline);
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
