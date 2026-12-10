//! Waydroid host adapter. Inventory does not start Android.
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
    const SOURCE_TIMEOUT: Duration = Duration::from_secs(2);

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

    struct AndroidUser {
        transport: String,
        id: u32,
    }

    impl AndroidUser {
        fn from_existing_transport(serial: Option<&str>, deadline: Instant) -> Option<Self> {
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let transport = adb::connected_transport(serial?, deadline)?;
            let id = adb::active_user(&transport, deadline)?;
            Some(Self { transport, id })
        }

        fn game_installer(&self, deadline: Instant) -> Option<String> {
            adb::installer(&self.transport, self.id, BRAWL_STARS.package, deadline)
        }

        fn wait_for_activity(&self, package: &str, deadline: Instant) -> Result<(), String> {
            while Instant::now() < deadline {
                let dump = adb::shell(&self.transport, "dumpsys activity activities", deadline)
                    .map_err(|error| {
                        format!("Запрос запуска передан. Не удалось проверить активность Android: {error}")
                    })?;
                if adb::resumed(&dump, self.id, package) {
                    return Ok(());
                }
                pause(deadline);
            }
            Err(format!("Android не подтвердил активность {package}."))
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
            AndroidUser::from_existing_transport(serial, deadline)
                .and_then(|user| user.game_installer(deadline))
        } else {
            None
        };
        Availability::Running {
            store: listed(apps, STORE),
            game: game_state(game, installer.as_deref()),
        }
    }

    fn inspect(deadline: Instant) -> Result<(Availability, Option<String>), String> {
        match session(deadline)? {
            Session::Stopped => Ok((Availability::Stopped, None)),
            Session::Transitioning => Err("Среда Waydroid меняет состояние.".into()),
            Session::Frozen => Ok((Availability::Frozen, None)),
            Session::Running { serial } => Ok((
                inventory(&ready_packages(deadline)?, serial.as_deref(), deadline),
                serial,
            )),
        }
    }

    pub fn availability() -> Result<Availability, String> {
        inspect(Instant::now() + INSPECT_TIMEOUT).map(|(availability, _)| availability)
    }

    pub fn report() -> String {
        use std::fmt::Write as _;

        let host = format!("Linux {}", env::consts::ARCH);
        let version = match run("waydroid", &["--version"], Instant::now() + INSPECT_TIMEOUT) {
            Ok(v) => v,
            Err(e) => return format!("{host}\n{e}"),
        };
        let mut report = format!("{host} · Waydroid {version}");
        let deadline = Instant::now() + INSPECT_TIMEOUT;
        let (store, game, serial) = match inspect(deadline) {
            Ok((Availability::Stopped, _)) => {
                return format!(
                    "{report}\nСессия остановлена. Запуск подготовленного Android: tapshift pc start."
                );
            }
            Ok((Availability::Frozen, _)) => {
                return format!(
                    "{report}\nКонтейнер приостановлен. Возобновление: tapshift pc start."
                );
            }
            Ok((Availability::Running { store, game }, serial)) => (store, game, serial),
            Err(error) => return format!("{report}\n{error}"),
        };
        let _ = write!(
            report,
            "\nAndroid загрузился\nGoogle Play: {}\nBrawl Stars: {}",
            if store {
                "пакет найден"
            } else {
                "пакет отсутствует"
            },
            match game {
                GameState::Missing => "пакет отсутствует",
                GameState::Play => "установщик Google Play",
                GameState::OtherInstaller => "другой установщик",
                GameState::Unverified => "установщик неизвестен",
            },
        );
        for (label, property) in [
            ("ABI Android", "ro.product.cpu.abilist"),
            ("Android Native Bridge", "ro.dalvik.vm.native.bridge"),
            ("Gralloc HAL", "ro.hardware.gralloc"),
            ("Vulkan HAL", "ro.hardware.vulkan"),
        ] {
            let value = run("waydroid", &["prop", "get", property], deadline);
            let value = match &value {
                Ok(value) if !value.is_empty() => value.as_str(),
                Ok(_) => "свойство не задано",
                Err(_) => "недоступно",
            };
            let _ = write!(report, "\n{label}: {value}");
        }
        let renderer = serial
            .and_then(|serial| adb::connected_transport(&serial, deadline))
            .and_then(|transport| {
                let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
                adb::shell(&transport, "dumpsys SurfaceFlinger", deadline).ok()
            });
        if let Some(renderer) = renderer
            .as_deref()
            .and_then(|dump| field(dump, "GLES"))
            .filter(|value| !value.is_empty())
        {
            let _ = write!(report, "\nGLES SurfaceFlinger: {renderer}");
        }
        report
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

    fn launch_package(
        package: &str,
        expected_serial: Option<&str>,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut current = session(deadline)?;
        if matches!(current, Session::Frozen) {
            thaw(deadline)?;
            current = session(deadline)?;
        }
        let Session::Running { serial } = current else {
            return Err("Сессия Waydroid временно недоступна.".into());
        };
        if expected_serial.is_some() && serial.as_deref() != expected_serial {
            return Err("Сессия Waydroid изменилась. Повторите запуск.".into());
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

    pub fn start_pc() -> Result<String, String> {
        let (deadline, _lock) = action()?;
        let (list, _) = ready_apps(deadline)?;
        Ok(if listed(&list, STORE) {
            "Android загрузился. В системе найден пакет Google Play."
        } else {
            "Android загрузился. В этой среде отсутствует Google Play."
        }
        .into())
    }

    pub fn open_store() -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let (list, serial) = ready_apps(deadline)?;
        if !listed(&list, STORE) {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        launch_package(STORE, serial.as_deref(), deadline)
    }

    pub fn launch_game() -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let (list, serial) = ready_apps(deadline)?;
        if !listed(&list, STORE) {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        if !listed(&list, BRAWL_STARS.package) {
            return Err("Brawl Stars отсутствует. Установите игру через Google Play.".into());
        }
        let unverified =
            "TapShift не смог подтвердить источник установки. Откройте Brawl Stars в Google Play.";
        let user = AndroidUser::from_existing_transport(serial.as_deref(), deadline).ok_or(
            "Активный профиль Waydroid недоступен через локальный ADB. Откройте Brawl Stars в Google Play.",
        )?;
        let installer = user.game_installer(deadline).ok_or(unverified)?;
        if installer != STORE {
            return Err(
                "Android указал другого установщика Brawl Stars. Откройте Google Play.".into(),
            );
        }
        if adb::active_user(
            &user.transport,
            deadline.min(Instant::now() + SOURCE_TIMEOUT),
        ) != Some(user.id)
        {
            return Err(
                "Активный профиль Android изменился или стал недоступен. Повторите запуск.".into(),
            );
        }
        launch_package(BRAWL_STARS.package, serial.as_deref(), deadline)?;
        user.wait_for_activity(
            BRAWL_STARS.package,
            deadline.min(Instant::now() + Duration::from_secs(15)),
        )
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
        launch_package(CLOCK, serial.as_deref(), deadline)?;
        if let Some(user) = AndroidUser::from_existing_transport(serial.as_deref(), deadline) {
            user.wait_for_activity(CLOCK, deadline.min(Instant::now() + Duration::from_secs(4)))?;
            return Ok("Android подтвердил активность системных часов.".into());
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
    Availability, GameState, availability, launch_game, open_store, report, run_probe, start_pc,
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

#[cfg(not(target_os = "linux"))]
pub fn start_pc() -> Result<String, String> {
    Err(
        "Для запуска Android на Windows откройте официальный клиент Google Play Игры для ПК."
            .into(),
    )
}
