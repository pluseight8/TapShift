//! Waydroid host adapter. Inventory does not start Android.
#[cfg(target_os = "linux")]
mod abi;

#[cfg(target_os = "linux")]
pub mod arm64;

#[cfg(target_os = "linux")]
mod adb;

#[cfg(target_os = "linux")]
mod command;

#[cfg(target_os = "linux")]
mod lifecycle;

#[cfg(target_os = "linux")]
mod presentation;

#[cfg(target_os = "linux")]
mod setup;

#[cfg(target_os = "linux")]
mod linux {
    use super::{
        abi, adb,
        command::{UNINITIALIZED_STATUS, run},
        lifecycle::{
            Startup, lock_launcher, pause, require_wayland, session_manager_owner,
            session_manager_present, stop_owned_session, thaw, uid,
        },
        presentation::{MULTI_WINDOWS, WindowSetup},
        setup,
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
    const ARM64_PROBE: &str = "io.github.pluseight8.tapshiftarm64/.Arm64Probe";
    const LAUNCHER_INTENT: &str =
        "-a android.intent.action.MAIN -c android.intent.category.LAUNCHER";
    // Keep task history off the ADB socket. Android 11 and 13 name the resumed record differently.
    const RESUMED_ACTIVITIES: &str = "dumpsys activity activities | grep -E \
        '^[[:space:]]*(topResumedActivity=|mResumedActivity[:=])[[:space:]]*ActivityRecord[{]'";
    const READY_TIMEOUT: Duration = Duration::from_secs(90);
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
        Uninitialized,
        Stopped,
        Frozen,
        Running {
            store: bool,
            game: GameState,
            windows: bool,
        },
    }

    pub enum PlayOpen {
        Store,
        Listing,
        NeedsWindows,
    }

    enum Session {
        Uninitialized,
        Stopped,
        Transitioning,
        Frozen,
        Running { serial: Option<String> },
    }

    struct ReadyApps {
        list: String,
        serial: Option<String>,
        startup: Option<Startup>,
    }

    impl ReadyApps {
        fn owned_session(&self, deadline: Instant) -> Option<String> {
            self.startup
                .as_ref()
                .and_then(|startup| startup.owned_session(deadline))
        }
    }

    struct AndroidUser {
        transport: String,
        id: u32,
    }

    impl AndroidUser {
        fn from_existing_transport(
            serial: Option<&str>,
            deadline: Instant,
        ) -> Result<Option<Self>, String> {
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let Some(transport) =
                serial.and_then(|serial| adb::connected_transport(serial, deadline))
            else {
                return Ok(None);
            };
            let id = adb::active_user(&transport, deadline)
                .ok_or("Не удалось определить активный профиль Android.")?;
            Ok(Some(Self { transport, id }))
        }

        fn package(
            &self,
            package: &str,
            deadline: Instant,
        ) -> Result<Option<adb::InstalledPackage>, String> {
            adb::package(&self.transport, self.id, package, deadline).map_err(|error| {
                format!("Не удалось проверить пакет {package} в активном профиле Android. {error}")
            })
        }

        fn require_current(&self, deadline: Instant) -> Result<(), String> {
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            if adb::active_user(&self.transport, deadline) != Some(self.id) {
                return Err(
                    "Активный профиль Android изменился или стал недоступен. Повторите запуск."
                        .into(),
                );
            }
            Ok(())
        }

        fn launcher(&self, package: &str, deadline: Instant) -> Result<Option<String>, String> {
            // Launcher activities need not declare CATEGORY_DEFAULT. Resolve
            // with Package Manager, then start the exact scoped component.
            let command = format!(
                "cmd package resolve-activity --brief --user {} {LAUNCHER_INTENT} -p {package}",
                self.id
            );
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let output = adb::shell(&self.transport, &command, deadline)
                .map_err(|error| format!("Не удалось найти активность {package}. {error}"))?;
            Ok(launcher_component(&output, package).map(str::to_owned))
        }

        fn start_activity(
            &self,
            package: &str,
            listing: Option<&str>,
            serial: Option<&str>,
            deadline: Instant,
        ) -> Result<bool, String> {
            let intent = if let Some(link) = listing {
                format!("-a android.intent.action.VIEW -d '{link}' -p {package}")
            } else {
                let Some(component) = self.launcher(package, deadline)? else {
                    return Ok(false);
                };
                format!("{LAUNCHER_INTENT} -n '{component}'")
            };
            select_window(self, package, serial, deadline)?;
            self.require_current(deadline)?;
            let launch_deadline = deadline.min(Instant::now() + Duration::from_secs(12));
            let command = format!("am start -W --user {} {intent}", self.id);
            let output = adb::shell(&self.transport, &command, launch_deadline)
                .map_err(|error| format!("Android не подтвердил запуск {package}. {error}"))?;
            self.require_current(deadline)?;
            Ok(activity_started(&output, package))
        }

        fn wait_for_activity(&self, package: &str, deadline: Instant) -> Result<(), String> {
            while Instant::now() < deadline {
                let dump = adb::shell(&self.transport, RESUMED_ACTIVITIES, deadline).map_err(|error| {
                    format!("Запрос запуска передан. Не удалось проверить активность Android: {error}")
                })?;
                if adb::resumed(&dump, self.id, package) {
                    return self.require_current(deadline);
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

    fn activity_started(output: &str, package: &str) -> bool {
        field(output, "Status") == Some("ok")
            && field(output, "Activity")
                .and_then(|component| component.split_once('/'))
                .is_some_and(|(name, activity)| name == package && !activity.is_empty())
    }

    fn launcher_component<'a>(output: &'a str, package: &str) -> Option<&'a str> {
        let component = output.trim().lines().last()?.trim();
        let (owner, class) = component.split_once('/')?;
        (owner == package
            && !class.is_empty()
            && class
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'_' | b'$')))
        .then_some(component)
    }

    fn parse_session(status: &str, uid: u32) -> Result<Session, String> {
        if status == UNINITIALIZED_STATUS {
            return Ok(Session::Uninitialized);
        }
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

    fn store_available(
        apps: &str,
        user: Option<&AndroidUser>,
        deadline: Instant,
    ) -> Result<bool, String> {
        match user {
            Some(user) => Ok(user.package(STORE, deadline)?.is_some()),
            None => Ok(listed(apps, STORE)),
        }
    }

    fn inventory(
        apps: &str,
        serial: Option<&str>,
        deadline: Instant,
    ) -> Result<Availability, String> {
        let user = AndroidUser::from_existing_transport(serial, deadline)?;
        let store = store_available(apps, user.as_ref(), deadline)?;
        let windows = store && WindowSetup::inspect(deadline)?.is_ready();
        let game = match user {
            Some(user) => {
                let package = user.package(BRAWL_STARS.package, deadline)?;
                user.require_current(deadline)?;
                game_state(
                    package.is_some(),
                    package.as_ref().and_then(|p| p.installer.as_deref()),
                )
            }
            None => game_state(listed(apps, BRAWL_STARS.package), None),
        };
        Ok(Availability::Running {
            store,
            game,
            windows,
        })
    }

    fn inspect(deadline: Instant) -> Result<(Availability, Option<String>), String> {
        match session(deadline)? {
            Session::Uninitialized => Ok((Availability::Uninitialized, None)),
            Session::Stopped => Ok((Availability::Stopped, None)),
            Session::Transitioning => Err("Среда Waydroid меняет состояние.".into()),
            Session::Frozen => Ok((Availability::Frozen, None)),
            Session::Running { serial } => Ok((
                inventory(&ready_packages(deadline)?, serial.as_deref(), deadline)?,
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
        let (store, game, windows, serial) = match inspect(deadline) {
            Ok((Availability::Uninitialized, _)) => {
                return format!(
                    "{report}\nСреда Waydroid не инициализирована. Подготовка: tapshift pc setup."
                );
            }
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
            Ok((
                Availability::Running {
                    store,
                    game,
                    windows,
                },
                serial,
            )) => (store, game, windows, serial),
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
        if store {
            let _ = write!(
                report,
                "\nОкно Waydroid: {}",
                if windows {
                    "настроено"
                } else {
                    "требуется настройка"
                }
            );
        }
        let abilist = property("ro.product.cpu.abilist", deadline);
        let bridge = property("ro.dalvik.vm.native.bridge", deadline);
        let release = property("ro.build.version.release", deadline);
        let sdk = property("ro.build.version.sdk", deadline);
        let gralloc = property("ro.hardware.gralloc", deadline);
        let vulkan = property("ro.hardware.vulkan", deadline);
        let egl = property("ro.hardware.egl", deadline);
        for (label, value) in [
            ("Версия Android", &release),
            ("Android API", &sdk),
            ("ABI Android", &abilist),
            ("Android Native Bridge", &bridge),
            ("EGL HAL", &egl),
            ("Gralloc HAL", &gralloc),
            ("Vulkan HAL", &vulkan),
        ] {
            let value = match value.as_deref() {
                Ok("") => "свойство не задано",
                Ok(value) => value,
                Err(_) => "недоступно",
            };
            let _ = write!(report, "\n{label}: {value}");
        }
        if let Some((major, minor)) = property("ro.opengles.version", deadline)
            .as_deref()
            .ok()
            .and_then(abi::gles_version)
        {
            let _ = write!(report, "\nЗаявленная версия OpenGL ES: {major}.{minor}");
        }
        if let Some(support) = abilist
            .as_deref()
            .ok()
            .and_then(|abis| abi::android_support(abis, bridge.as_deref().ok(), env::consts::ARCH))
        {
            let _ = write!(report, "\nЗаявленная совместимость: {support}");
        }
        let transport = serial
            .as_deref()
            .and_then(|serial| adb::connected_transport(serial, deadline));
        if game != GameState::Missing
            && let Some(transport) = &transport
        {
            let abi_deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let installed_abi = adb::active_user(transport, abi_deadline).and_then(|user| {
                let command = format!("dumpsys package {}", BRAWL_STARS.package);
                let dump = adb::shell(transport, &command, abi_deadline).ok()?;
                abi::installed_package_abi(&dump, BRAWL_STARS.package, user).map(str::to_owned)
            });
            let _ = write!(
                report,
                "\nABI установленной Brawl Stars: {}",
                installed_abi.as_deref().unwrap_or("не подтверждён"),
            );
        }
        if let Some(features) = transport
            .as_deref()
            .and_then(|transport| {
                let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
                adb::shell(transport, "pm list features", deadline).ok()
            })
            .filter(|features| features.lines().any(|line| line.starts_with("feature:")))
        {
            for feature in features
                .lines()
                .filter_map(|line| line.strip_prefix("feature:"))
            {
                if feature.starts_with("android.hardware.vulkan.")
                    || feature == "android.hardware.touchscreen"
                    || feature.starts_with("android.hardware.touchscreen.multitouch")
                {
                    let _ = write!(report, "\nAndroid feature: {feature}");
                }
            }
        } else {
            let _ = write!(
                report,
                "\nСистемные функции Android: не удалось прочитать через локальный ADB"
            );
        }
        let renderer = transport.as_deref().and_then(|transport| {
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            adb::shell(transport, "dumpsys SurfaceFlinger", deadline).ok()
        });
        if let Some(renderer) = renderer
            .as_deref()
            .and_then(|dump| field(dump, "GLES"))
            .filter(|value| !value.is_empty())
        {
            let _ = write!(report, "\nGLES SurfaceFlinger: {renderer}");
        } else {
            let _ = write!(
                report,
                "\nGLES SurfaceFlinger: не удалось прочитать через локальный ADB"
            );
        }
        report
    }

    pub fn check_arm64() -> Result<String, String> {
        use std::fmt::Write as _;

        let deadline = Instant::now() + Duration::from_secs(30);
        let Session::Running { serial } = session(deadline)? else {
            return Err("Для проверки ARM64 нужна активная сессия Waydroid.".into());
        };
        let abilist = property("ro.product.cpu.abilist", deadline)?;
        if abilist.is_empty() {
            return Err("Android не сообщил список ABI. Дождитесь загрузки Waydroid.".into());
        }
        if !abi::declares_arm64(&abilist) {
            return Err(format!(
                "Текущий Android не поддерживает arm64-v8a. ABI: {abilist}."
            ));
        }
        if env::consts::ARCH == "x86_64"
            && !abi::bridge_configured(&property("ro.dalvik.vm.native.bridge", deadline)?)
        {
            return Err("Android заявляет arm64-v8a, но Native Bridge на x86-64 отключён.".into());
        }
        let user = AndroidUser::from_existing_transport(serial.as_deref(), deadline)?.ok_or(
            "Для проверки выполнения ARM64 нужен уже авторизованный локальный ADB этой сессии.",
        )?;
        let rounds = 200_000;
        let mut report = String::new();
        for seed in [734_126_251, 82_716_291] {
            let command = format!(
                "am instrument -w --user {} -e seed {seed} -e rounds {rounds} {ARM64_PROBE}",
                user.id,
            );
            let output = adb::shell(&user.transport, &command, deadline)
                .map_err(|error| format!("Проверка ARM64 прервана: {error}"))?;
            let elapsed = abi::arm64_probe_result(&output, seed, rounds).ok_or_else(|| {
                let details = output.lines().find_map(|line| {
                    line.strip_prefix("INSTRUMENTATION_RESULT: error=")
                        .or_else(|| line.strip_prefix("INSTRUMENTATION_FAILED: "))
                });
                match details {
                    Some(details) => format!(
                        "Android не подтвердил выполнение ARM64. {}",
                        details.chars().filter(|ch| !ch.is_control()).take(300).collect::<String>()
                    ),
                    None => "Android не подтвердил выполнение ARM64. Проверьте вывод am instrument собственного диагностического пакета.".into(),
                }
            })?;
            let _ = writeln!(
                report,
                "ARM64 JNI · seed {seed} · {rounds} итераций · {elapsed} нс · результат совпал"
            );
        }
        Ok(report.trim_end().into())
    }

    fn ready_apps(deadline: Instant) -> Result<ReadyApps, String> {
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
                Session::Uninitialized => {
                    return Err(
                        "Среда Waydroid не инициализирована. Установите Android с Google Apps в TapShift."
                            .into(),
                    );
                }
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
                    Ok(list) => {
                        return Ok(ReadyApps {
                            list,
                            serial,
                            startup,
                        });
                    }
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

    fn property(name: &str, deadline: Instant) -> Result<String, String> {
        run("waydroid", &["prop", "get", name], deadline)
    }

    fn ready_packages(deadline: Instant) -> Result<String, String> {
        if run("waydroid", &["prop", "get", "sys.boot_completed"], deadline)? != "1" {
            return Err("Android ещё загружается.".into());
        }
        // Boot readiness is separate from inventory. An image without any
        // enabled launcher activities may legitimately return an empty list.
        run("waydroid", &["app", "list"], deadline)
    }

    fn ready_session(expected_serial: Option<&str>, deadline: Instant) -> Result<(), String> {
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
        Ok(())
    }

    fn launch_package(
        package: &str,
        expected_serial: Option<&str>,
        deadline: Instant,
    ) -> Result<(), String> {
        ready_session(expected_serial, deadline)?;
        run("waydroid", &["app", "launch", package], deadline)?;
        confirm_window(package, deadline)
    }

    fn select_window(
        user: &AndroidUser,
        package: &str,
        expected_serial: Option<&str>,
        deadline: Instant,
    ) -> Result<(), String> {
        ready_session(expected_serial, deadline)?;
        user.require_current(deadline)?;
        run(
            "waydroid",
            &["prop", "set", "waydroid.active_apps", package],
            deadline,
        )?;
        confirm_window(package, deadline)
    }

    fn confirm_window(package: &str, deadline: Instant) -> Result<(), String> {
        if property("waydroid.active_apps", deadline)? != package {
            return Err(format!("Waydroid не подтвердил выбор окна {package}."));
        }
        Ok(())
    }

    fn action() -> Result<(Instant, File), String> {
        let deadline = Instant::now() + READY_TIMEOUT;
        let lock = lock_launcher(deadline)?;
        Ok((deadline, lock))
    }

    fn ready_store(
        apps: &ReadyApps,
        user: Option<&AndroidUser>,
        deadline: Instant,
    ) -> Result<bool, String> {
        if !store_available(&apps.list, user, deadline)? {
            return Ok(false);
        }
        if let Some(user) = user {
            let launchable = user.launcher(STORE, deadline)?.is_some();
            user.require_current(deadline)?;
            return Ok(launchable);
        }
        Ok(true)
    }

    pub fn start_pc() -> Result<String, String> {
        let (deadline, _lock) = action()?;
        let apps = ready_apps(deadline)?;
        let user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        Ok(if ready_store(&apps, user.as_ref(), deadline)? {
            "Android загрузился. Google Play найден."
        } else {
            "Android загрузился. В этой среде нет запускаемого Google Play."
        }
        .into())
    }

    pub fn open_setup() -> Result<(), String> {
        require_wayland()?;
        let deadline = Instant::now() + INSPECT_TIMEOUT;
        let _lock = lock_launcher(deadline)?;
        if !matches!(session(deadline)?, Session::Uninitialized) {
            return Err(
                "Waydroid уже инициализирован. Откройте Google Play через TapShift.".into(),
            );
        }
        setup::initialize_or_attach()?;
        let deadline = Instant::now() + READY_TIMEOUT;
        let apps = ready_apps(deadline)?;
        let owner = apps.owned_session(deadline);
        let check = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)
            .and_then(|user| {
                if ready_store(&apps, user.as_ref(), deadline)? {
                    Ok(user)
                } else {
                    Err("Android загрузился, но в этой среде нет запускаемого Google Play.".into())
                }
            });
        let user = match check {
            Ok(user) => user,
            Err(error) => {
                if let Some(owner) = owner {
                    let _ = stop_owned_session(&owner, deadline);
                }
                return Err(error);
            }
        };
        if let Some(owner) = owner {
            let setup = WindowSetup::inspect(deadline)?;
            if !setup.is_ready() {
                let (apps, user) =
                    restart_window_session(setup, user.as_ref(), Some(&owner), deadline)?;
                if !ready_store(&apps, user.as_ref(), deadline)? {
                    return Err("После перезапуска Waydroid не нашёл Google Play.".into());
                }
            }
        }
        Ok(())
    }

    fn restart_for_windows(
        setup: WindowSetup,
        owner: Option<&str>,
        deadline: Instant,
    ) -> Result<ReadyApps, String> {
        if let Some(owner) = owner
            && session_manager_owner(deadline).as_deref() != Some(owner)
        {
            return Err("Сессия Waydroid изменилась во время настройки окна.".into());
        }
        setup.apply(deadline)?;
        if let Some(owner) = owner {
            stop_owned_session(owner, deadline)?;
        } else {
            run("waydroid", &["session", "stop"], deadline)?;
        }
        while Instant::now() < deadline {
            if matches!(session(deadline)?, Session::Stopped) && !session_manager_present(deadline)?
            {
                let apps = ready_apps(deadline)?;
                if WindowSetup::inspect(deadline)?.is_ready() {
                    return Ok(apps);
                }
                return Err("Настройка окна Waydroid не сохранилась после перезапуска.".into());
            }
            pause(deadline);
        }
        Err("Waydroid не завершил предыдущую сессию.".into())
    }

    fn restart_window_session(
        setup: WindowSetup,
        previous: Option<&AndroidUser>,
        owner: Option<&str>,
        deadline: Instant,
    ) -> Result<(ReadyApps, Option<AndroidUser>), String> {
        let apps = restart_for_windows(setup, owner, deadline)?;
        let user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        if let Some(previous) = previous
            && user.as_ref().map(|user| user.id) != Some(previous.id)
        {
            return Err("Активный профиль Android изменился после перезапуска Waydroid.".into());
        }
        Ok((apps, user))
    }

    pub fn open_store(enable_windows: bool) -> Result<PlayOpen, String> {
        let (deadline, _lock) = action()?;
        let mut apps = ready_apps(deadline)?;
        let mut user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        if !store_available(&apps.list, user.as_ref(), deadline)? {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        let setup = WindowSetup::inspect(deadline)?;
        if !setup.is_ready() {
            let owner = apps.owned_session(deadline);
            if !enable_windows && owner.is_none() {
                return Ok(PlayOpen::NeedsWindows);
            }
            (apps, user) =
                restart_window_session(setup, user.as_ref(), owner.as_deref(), deadline)?;
            if !store_available(&apps.list, user.as_ref(), deadline)? {
                return Err("После перезапуска Waydroid не нашёл Google Play.".into());
            }
        }
        let serial = apps.serial.as_deref();
        if let Some(user) = user {
            if user.start_activity(STORE, Some(&BRAWL_STARS.market_url()), serial, deadline)? {
                return Ok(PlayOpen::Listing);
            }
            if !user.start_activity(STORE, None, serial, deadline)? {
                return Err("Android не подтвердил открытие Google Play.".into());
            }
        } else {
            launch_package(STORE, serial, deadline)?;
        }
        Ok(PlayOpen::Store)
    }

    fn verified_game_user(
        apps: &ReadyApps,
        user: Option<AndroidUser>,
        deadline: Instant,
    ) -> Result<AndroidUser, String> {
        if !store_available(&apps.list, user.as_ref(), deadline)? {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        let missing = "Brawl Stars недоступна в активном профиле. Проверьте игру в Google Play.";
        let Some(user) = user else {
            return Err(if listed(&apps.list, BRAWL_STARS.package) {
                "Активный профиль Waydroid недоступен через локальный ADB. Откройте Brawl Stars в Google Play."
            } else {
                missing
            }.into());
        };
        let game = user
            .package(BRAWL_STARS.package, deadline)?
            .ok_or(missing)?;
        let installer = game.installer.as_deref().ok_or(
            "TapShift не смог подтвердить источник установки. Откройте Brawl Stars в Google Play.",
        )?;
        if installer != STORE {
            return Err(
                "Android указал другого установщика Brawl Stars. Откройте Google Play.".into(),
            );
        }
        Ok(user)
    }

    pub fn launch_game() -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let mut apps = ready_apps(deadline)?;
        let connected = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        let mut user = verified_game_user(&apps, connected, deadline)?;
        let setup = WindowSetup::inspect(deadline)?;
        if !setup.is_ready() {
            let owner = apps
                .owned_session(deadline)
                .ok_or("Настройте окно Waydroid в разделе Google Play.")?;
            user.require_current(deadline)?;
            let (restarted, connected) =
                restart_window_session(setup, Some(&user), Some(&owner), deadline)?;
            apps = restarted;
            user = verified_game_user(&apps, connected, deadline)?;
        }
        if !user.start_activity(BRAWL_STARS.package, None, apps.serial.as_deref(), deadline)? {
            return Err("Android не подтвердил запрос запуска Brawl Stars.".into());
        }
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
        let apps = ready_apps(deadline)?;
        if !vanilla_channel(&run(
            "waydroid",
            &["prop", "get", "waydroid.system_ota"],
            deadline,
        )?) {
            return Err("Проба рассчитана на официальный стенд Waydroid VANILLA".into());
        }
        if listed(&apps.list, STORE) || !listed(&apps.list, CLOCK) {
            return Err("Для пробы нужен образ VANILLA с системными часами".into());
        }
        if property(MULTI_WINDOWS, deadline)? != "true" {
            return Err("Для пробы требуется режим отдельных окон Waydroid".into());
        }
        launch_package(CLOCK, apps.serial.as_deref(), deadline)?;
        if let Some(user) = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?
        {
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
            assert!(matches!(
                parse_session(UNINITIALIZED_STATUS, 1000),
                Ok(Session::Uninitialized)
            ));
        }

        #[test]
        fn listing_requires_android_to_acknowledge_the_exact_store_activity() {
            let result = "Status: ok\r\nActivity: com.android.vending/.AssetBrowserActivity\r\n";
            assert!(activity_started(result, STORE));
            assert!(!activity_started(
                &result.replace("Status: ok", "Status: timeout"),
                STORE
            ));
            assert!(!activity_started(
                &result.replace(STORE, "com.android.vending.other"),
                STORE
            ));
            assert!(!activity_started("Status: ok\n", STORE));
        }

        #[test]
        fn launcher_resolution_requires_a_component_in_the_requested_package() {
            let component = "com.android.vending/.Main$Splash";
            let response = format!("priority=0 isDefault=false\n{component}\r\n");
            assert_eq!(launcher_component(&response, STORE), Some(component));
            assert_eq!(launcher_component("android/.ResolverActivity", STORE), None);
            assert_eq!(
                launcher_component("com.android.vending/.Main extra", STORE),
                None
            );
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
    Availability, GameState, PlayOpen, availability, check_arm64, launch_game, open_setup,
    open_store, report, run_probe, start_pc,
};

#[cfg(windows)]
pub fn report() -> String {
    crate::official::windows_report()
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn report() -> String {
    unsupported_probe()
}

#[cfg(not(target_os = "linux"))]
pub fn run_probe() -> Result<String, String> {
    Err(unsupported_probe())
}

#[cfg(not(target_os = "linux"))]
fn unsupported_probe() -> String {
    format!(
        "Проба Waydroid доступна на Linux. Текущая ОС — {}.",
        std::env::consts::OS
    )
}

#[cfg(not(target_os = "linux"))]
pub fn start_pc() -> Result<String, String> {
    Err(
        "Для запуска Android на Windows откройте официальный клиент Google Play Игры для ПК."
            .into(),
    )
}
