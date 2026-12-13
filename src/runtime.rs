//! Waydroid host adapter. Inventory does not start Android.
#[cfg(target_os = "linux")]
mod abi;

#[cfg(target_os = "linux")]
pub mod arm64;

#[cfg(target_os = "linux")]
mod waydroid_layer;
#[cfg(target_os = "linux")]
pub(crate) mod waydroid_profile;

#[cfg(target_os = "linux")]
pub(crate) mod waydroid_input;

#[cfg(target_os = "linux")]
mod adb;
#[cfg(target_os = "linux")]
pub(crate) use adb::private::serve as serve_adb;

#[cfg(target_os = "linux")]
mod command;

#[cfg(target_os = "linux")]
mod lifecycle;

#[cfg(target_os = "linux")]
mod package_watch;
#[cfg(target_os = "linux")]
pub(crate) use package_watch::PackageWatch;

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
            Startup, StartupState, lock_launcher, pause, require_wayland, session_manager_owner,
            session_manager_present, stop_owned_session, thaw, uid,
        },
        presentation::{MULTI_WINDOWS, WindowSetup},
        setup,
        waydroid_profile::EntryPoints,
    };
    use crate::game::BRAWL_STARS;
    use std::{
        env,
        fs::File,
        net::Ipv4Addr,
        sync::{
            OnceLock,
            atomic::{AtomicU8, Ordering},
        },
        time::{Duration, Instant},
    };

    const CLOCK: &str = "com.android.deskclock";
    const STORE: &str = "com.android.vending";
    // The Play Store's SHA-256 signing certificate, published for this exact
    // package at https://play.google.com/.well-known/assetlinks.json.
    const PLAY_SIGNER: &str = "F0:FD:6C:5B:41:0F:25:CB:25:C3:B5:33:46:C8:97:2F:AE:30:F8:EE:74:11:DF:91:04:80:AD:6B:2D:60:DB:83";
    // com.supercell.brawlstars in https://link.brawlstars.com/.well-known/assetlinks.json.
    const BRAWL_SIGNER: &str = "73:1A:29:E8:0B:7C:A8:9C:7E:9B:39:D3:81:82:1E:E8:DC:CD:1B:04:56:78:2F:78:86:50:94:5E:7D:60:D8:D3";
    const ARM64_PROBE: &str = "io.github.pluseight8.tapshiftarm64";
    const LAUNCHER_INTENT: &str =
        "-a android.intent.action.MAIN -c android.intent.category.LAUNCHER";
    // Keep task history off the ADB socket. Include both the focused activity
    // and older per-task records for dumps that lack the global summary.
    const RESUMED_ACTIVITIES: &str = "dumpsys activity activities | grep -E \
        '^[[:space:]]*(ResumedActivity:|topResumedActivity=|mResumedActivity[:=])[[:space:]]*(ActivityRecord[{]|null)'";
    const READY_TIMEOUT: Duration = Duration::from_secs(90);
    const INSPECT_TIMEOUT: Duration = Duration::from_secs(12);
    const SOURCE_TIMEOUT: Duration = Duration::from_secs(2);
    const ADDRESS_REQUIRED: &str = "Waydroid не сообщил локальный адрес. Проверьте сеть Android.";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum GameState {
        Missing,
        Play,
        OtherInstaller,
        Unverified,
        UnknownSigner,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PlayState {
        Missing,
        LauncherOnly,
        Signed,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Availability {
        Uninitialized,
        Stopped,
        Frozen,
        Running {
            store: PlayState,
            game: GameState,
            windows: bool,
        },
    }

    pub enum PlayOpen {
        Store,
        LauncherOnly,
        Listing,
        SignIn,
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

        // On a cold boot IPlatform can publish a partial launcher list even
        // after sys.boot_completed=1. Retry only the read, never a launch or
        // a failed signature check. Do not follow a replacement session.
        fn settle_launchers(
            &mut self,
            deadline: Instant,
            check: impl Fn() -> Result<(), String>,
            ready: impl Fn(&str) -> bool,
        ) -> Result<(), String> {
            if self.startup.is_none() || ready(&self.list) {
                return Ok(());
            }
            let changed = "Сессия Waydroid изменилась во время загрузки списка приложений.";
            let owner = self.owned_session(deadline).ok_or(changed)?;
            for _ in 0..3 {
                check()?;
                pause(deadline);
                check()?;
                if session_manager_owner(deadline).as_ref() != Some(&owner) {
                    return Err(changed.into());
                }
                let Session::Running { serial } = session(deadline)? else {
                    return Err(changed.into());
                };
                if self.serial.is_some() && self.serial != serial {
                    return Err(changed.into());
                }
                let list = ready_packages(deadline)?;
                if session_manager_owner(deadline).as_ref() != Some(&owner) {
                    return Err(changed.into());
                }
                check()?;
                self.serial = serial;
                self.list = list;
                if ready(&self.list) {
                    break;
                }
            }
            Ok(())
        }

        fn has_store(
            &mut self,
            user: Option<&AndroidUser>,
            deadline: Instant,
            check: impl Fn() -> Result<(), String>,
        ) -> Result<bool, String> {
            if user.is_none() {
                self.settle_launchers(deadline, check, |list| listed_launcher(list, STORE))?;
            }
            store_available(&self.list, user, deadline)
        }

        fn refresh_address(
            &mut self,
            deadline: Instant,
            check: impl Fn() -> Result<(), String>,
        ) -> Result<(), String> {
            if self.serial.is_some() {
                return Ok(());
            }
            // Waydroid reads its address from the DHCP lease. Android can
            // finish booting and list apps before the lease becomes visible.
            check()?;
            let until = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let owner =
                session_manager_owner(until).ok_or("Не удалось проверить сессию Waydroid.")?;
            while Instant::now() < until {
                check()?;
                let current = session(until);
                if Instant::now() >= until {
                    break;
                }
                let current = current?;
                let current_owner = session_manager_owner(until);
                if current_owner.is_none() && Instant::now() >= until {
                    break;
                }
                if current_owner.as_ref() != Some(&owner) {
                    return Err("Сессия Waydroid изменилась. Подключение прервано.".into());
                }
                check()?;
                let Session::Running { serial } = current else {
                    return Err("Сессия Waydroid временно недоступна.".into());
                };
                if serial.is_some() {
                    self.serial = serial;
                    return Ok(());
                }
                pause(until);
            }
            // The inventory is still useful if no address was assigned.
            // Only a verified connection can authorize a game launch.
            check()
        }
    }

    struct AndroidUser {
        transport: adb::Transport,
        id: u32,
    }

    impl AndroidUser {
        fn from_existing_transport(
            serial: Option<&str>,
            deadline: Instant,
        ) -> Result<Option<Self>, String> {
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let Some(serial) = serial else {
                return Ok(None);
            };
            let Some(transport) = adb::connected_transport(serial, deadline)? else {
                return Ok(None);
            };
            Self::new(transport, deadline).map(Some)
        }

        fn new(transport: adb::Transport, deadline: Instant) -> Result<Self, String> {
            let id = adb::active_user(&transport, deadline)
                .ok_or("Не удалось определить активный профиль Android.")?;
            Ok(Self { transport, id })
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

        fn resolve(
            &self,
            package: &str,
            intent: &str,
            deadline: Instant,
        ) -> Result<Option<String>, String> {
            let command = format!(
                "cmd package resolve-activity --brief --user {} {intent} -p {package}",
                self.id
            );
            let deadline = deadline.min(Instant::now() + SOURCE_TIMEOUT);
            let output = adb::shell(&self.transport, &command, deadline)
                .map_err(|error| format!("Не удалось найти активность {package}. {error}"))?;
            Ok(launcher_component(&output, package).map(str::to_owned))
        }

        fn launcher(&self, package: &str, deadline: Instant) -> Result<Option<String>, String> {
            // Launcher activities need not declare CATEGORY_DEFAULT.
            self.resolve(package, LAUNCHER_INTENT, deadline)
        }

        fn signed_by(
            &self,
            package: &str,
            signer: &str,
            deadline: Instant,
        ) -> Result<bool, String> {
            // Signing keys are package-wide. Omitting --user avoids fetching
            // per-user link preferences. This is a read, not a verification request.
            let links = adb::shell(
                &self.transport,
                &format!("pm get-app-links {package}"),
                deadline.min(Instant::now() + SOURCE_TIMEOUT),
            )
            .map_err(|_| format!("Не удалось запросить сертификат {package} у Android."))?;
            Ok(signer_matches(&links, package, signer))
        }

        fn check_store(&self, deadline: Instant) -> Result<bool, String> {
            if self.package(STORE, deadline)?.is_none() {
                return Ok(false);
            }
            if !self.signed_by(STORE, PLAY_SIGNER, deadline)? {
                return Err("Не удалось подтвердить подпись Google Play. Проверьте происхождение магазина перед входом в аккаунт.".into());
            }
            Ok(self.launcher(STORE, deadline)?.is_some())
        }

        fn check_game(&self, deadline: Instant) -> Result<GameState, String> {
            let Some(game) = self.package(BRAWL_STARS.package, deadline)? else {
                return Ok(GameState::Missing);
            };
            Ok(match game.installer.as_deref() {
                None => GameState::Unverified,
                Some(STORE) if self.signed_by(BRAWL_STARS.package, BRAWL_SIGNER, deadline)? => {
                    GameState::Play
                }
                Some(STORE) => GameState::UnknownSigner,
                Some(_) => GameState::OtherInstaller,
            })
        }

        fn start_activity(
            &self,
            package: &str,
            listing: Option<&str>,
            serial: Option<&str>,
            deadline: Instant,
        ) -> Result<bool, String> {
            let intent = if let Some(link) = listing {
                let view = format!(
                    "-a android.intent.action.VIEW -c android.intent.category.DEFAULT -d '{link}'"
                );
                if self.resolve(package, &view, deadline)?.is_none() {
                    return Ok(false);
                }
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

        fn wait_for_activity(&self, package: &str, deadline: Instant) -> Result<String, String> {
            while Instant::now() < deadline {
                let dump = adb::shell(&self.transport, RESUMED_ACTIVITIES, deadline).map_err(|error| {
                    format!("Запрос запуска передан. Не удалось проверить активность Android: {error}")
                })?;
                if let Some(activity) = adb::resumed_activity(&dump, self.id, package) {
                    self.require_current(deadline)?;
                    return Ok(activity.to_owned());
                }
                pause(deadline);
            }
            Err(format!("Android не подтвердил активность {package}."))
        }

        fn confirm_play(&self, request: PlayOpen, deadline: Instant) -> Result<PlayOpen, String> {
            // A cold start can transition through several Play activities even
            // after am start -W returns. Sample until the same destination is
            // resumed twice. Only Play has a known deep link and sign-in flow.
            let deadline = deadline.min(Instant::now() + Duration::from_secs(5));
            let mut last = None;
            loop {
                let activity = self.wait_for_activity(STORE, deadline)?;
                if activity
                    == "com.google.android.finsky.unauthenticated.activity.UnauthenticatedMainActivity"
                {
                    return Ok(PlayOpen::SignIn);
                }
                if last.as_ref() == Some(&activity)
                    && activity
                        != "com.google.android.finsky.activities.MarketDeepLinkHandlerActivity"
                {
                    return Ok(request);
                }
                last = Some(activity);
                pause(deadline);
            }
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
        // Even `waydroid status` can activate the stock system service on
        // D-Bus. Passive inspection must never claim a dormant private host.
        if super::waydroid_profile::dormant()? {
            return Ok(Session::Stopped);
        }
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

    fn listed_launcher(apps: &str, package: &str) -> bool {
        let mut selected = false;
        let mut categories = false;
        for line in apps.lines() {
            if let Some(name) = line.strip_prefix("packageName:") {
                selected = name.trim() == package;
                categories = false;
            } else if selected && line.trim_end() == "categories:" {
                categories = true;
            } else if categories && line.starts_with('\t') {
                if line.trim() == "android.intent.category.LAUNCHER" {
                    return true;
                }
            } else {
                selected = false;
                categories = false;
            }
        }
        false
    }

    fn signer_matches(output: &str, package: &str, expected: &str) -> bool {
        let mut lines = output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        if lines.next().and_then(|line| line.strip_suffix(':')) != Some(package) {
            return false;
        }
        let mut verified = false;
        for line in lines {
            if let Some(value) = line.strip_prefix("Signatures:") {
                let signer = value
                    .trim()
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'));
                if verified || !signer.is_some_and(|v| v.eq_ignore_ascii_case(expected)) {
                    return false;
                }
                verified = true;
            } else if line.ends_with(':')
                && !matches!(
                    line,
                    "Domain verification state:" | "Invalid autoVerify domains:"
                )
            {
                return false;
            }
        }
        verified
    }

    fn store_available(
        apps: &str,
        user: Option<&AndroidUser>,
        deadline: Instant,
    ) -> Result<bool, String> {
        match user {
            Some(user) => user.check_store(deadline),
            None => Ok(listed_launcher(apps, STORE)),
        }
    }

    fn inventory(
        apps: &str,
        serial: Option<&str>,
        deadline: Instant,
    ) -> Result<Availability, String> {
        let user = AndroidUser::from_existing_transport(serial, deadline)?;
        user_inventory(apps, user.as_ref(), deadline)
    }

    fn user_inventory(
        apps: &str,
        user: Option<&AndroidUser>,
        deadline: Instant,
    ) -> Result<Availability, String> {
        let store = if !store_available(apps, user, deadline)? {
            PlayState::Missing
        } else if user.is_some() {
            PlayState::Signed
        } else {
            PlayState::LauncherOnly
        };
        let windows = store != PlayState::Missing && WindowSetup::inspect(deadline)?.is_ready();
        let game = match user {
            Some(user) if store == PlayState::Signed => {
                let game = user.check_game(deadline)?;
                user.require_current(deadline)?;
                game
            }
            _ if listed(apps, BRAWL_STARS.package) => GameState::Unverified,
            _ => GameState::Missing,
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

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum EntryInventory {
        Sleeping,
        NeedsWindows,
        GameListed,
        GameMissing,
    }

    // The marker is available even when Android is asleep. Do not wake the
    // container, connect to ADB or equate launcher visibility with provenance.
    pub fn entry_inventory(entries: &EntryPoints) -> Result<EntryInventory, String> {
        let deadline = Instant::now() + INSPECT_TIMEOUT;
        if !matches!(session(deadline)?, Session::Running { .. }) {
            return Ok(EntryInventory::Sleeping);
        }
        entries.require_active()?;
        let list = ready_packages(deadline)?;
        let game = listed(&list, BRAWL_STARS.package);
        let windows = WindowSetup::inspect(deadline)?.is_ready();
        entries.require_active()?;
        Ok(if !windows {
            EntryInventory::NeedsWindows
        } else if game {
            EntryInventory::GameListed
        } else {
            EntryInventory::GameMissing
        })
    }

    pub fn report() -> String {
        use std::fmt::Write as _;

        let host = format!("Linux {}", env::consts::ARCH);
        if matches!(super::waydroid_profile::dormant(), Ok(true)) {
            return format!(
                "{host} · Отдельный профиль Waydroid ARM64 остановлен. Откройте Google Play или Brawl Stars в TapShift."
            );
        }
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
            match store {
                PlayState::Signed => "подпись совпала с сертификатом Google",
                PlayState::LauncherOnly => "найден com.android.vending, подпись не проверена",
                PlayState::Missing => "нет доступного приложения",
            },
            match game {
                GameState::Missing => "пакет отсутствует",
                GameState::Play =>
                    "установщик Google Play, подпись совпала с сертификатом Supercell",
                GameState::UnknownSigner => "подпись игры не подтверждена",
                GameState::OtherInstaller => "другой установщик",
                GameState::Unverified => "установщик неизвестен",
            },
        );
        if store != PlayState::Missing {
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
            .and_then(|serial| adb::connected_transport(serial, deadline).ok().flatten());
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
            .as_ref()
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
        let renderer = transport.as_ref().and_then(|transport| {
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
        let sdk = property("ro.build.version.sdk", deadline)?
            .parse::<u32>()
            .ok()
            .filter(|&sdk| sdk > 0)
            .ok_or("Android не сообщил корректный уровень API для проверки JNI.")?;
        let user = AndroidUser::from_existing_transport(serial.as_deref(), deadline)?.ok_or(
            "Для проверки выполнения ARM64 нужен уже авторизованный локальный ADB этой сессии.",
        )?;
        let critical = if sdk >= abi::NAMED_CRITICAL_SDK {
            "CriticalNative через регистрацию и по имени"
        } else {
            "CriticalNative через регистрацию"
        };
        let rounds = 200_000;
        let mut report = String::new();
        for seed in [734_126_251, 7_019_232_145_678_901_234] {
            let dump = adb::shell(
                &user.transport,
                &format!("dumpsys package {ARM64_PROBE}"),
                deadline.min(Instant::now() + SOURCE_TIMEOUT),
            )
            .map_err(|error| format!("Не удалось проверить ABI пробы в Android. {error}"))?;
            if abi::installed_package_abi(&dump, ARM64_PROBE, user.id) != Some("arm64-v8a") {
                return Err("Android не подтвердил установку ARM64-пробы для arm64-v8a в текущем профиле. Установите сборку tools/arm64-probe с NDK.".into());
            }
            user.require_current(deadline)?;
            let command = format!(
                "am instrument -w --user {} -e seed {seed} -e rounds {rounds} -e jni registered {ARM64_PROBE}/.Arm64Probe",
                user.id,
            );
            let output = adb::shell(&user.transport, &command, deadline)
                .map_err(|error| format!("Проверка ARM64 прервана: {error}"))?;
            user.require_current(deadline)?;
            let elapsed = abi::arm64_probe_result(&output, seed, rounds, sdk).ok_or_else(|| {
                if output.lines().any(|line| line == "INSTRUMENTATION_RESULT: shortMsg=Process crashed.") {
                    return "Процесс ARM64-пробы аварийно завершился. Проверьте поддержку JNI в Native Bridge этой версии Android.".into();
                }
                let details = output.lines().find_map(|line| {
                    line.strip_prefix("INSTRUMENTATION_RESULT: error=")
                        .or_else(|| line.strip_prefix("INSTRUMENTATION_FAILED: "))
                });
                match details {
                    Some("normal") => "ARM64 вернул неверный результат для обычного метода RegisterNatives.".into(),
                    Some("critical") => "ARM64 вернул неверный результат для метода @CriticalNative через RegisterNatives.".into(),
                    Some("critical_by_name") => "ARM64 вернул неверный результат для метода @CriticalNative при поиске по имени.".into(),
                    Some(details) => format!(
                        "Android не подтвердил выполнение ARM64. {}",
                        details.chars().filter(|ch| !ch.is_control()).take(300).collect::<String>()
                    ),
                    None if sdk >= abi::NAMED_CRITICAL_SDK
                        && output.lines().any(|line| line == "INSTRUMENTATION_RESULT: tapshift_jni=pass")
                        && !output.lines().any(|line| line.starts_with("INSTRUMENTATION_RESULT: critical_by_name=")) =>
                        "Нет результата @CriticalNative по имени. Обновите ARM64-пробу из tools/arm64-probe с NDK.".into(),
                    None => "Android не подтвердил все вызовы ARM64. Проверьте версию пробы с NDK и результаты RegisterNatives и CriticalNative.".into(),
                }
            })?;
            let _ = writeln!(
                report,
                "ARM64 JNI · seed {seed} · {rounds} итераций за {elapsed} нс · fold, RegisterNatives и {critical} совпали с эталоном"
            );
        }
        Ok(report.trim_end().into())
    }

    fn ready_apps(deadline: Instant) -> Result<ReadyApps, String> {
        wait_for_apps(deadline, || Ok(()))
    }

    fn wait_for_apps(
        deadline: Instant,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<ReadyApps, String> {
        check()?;
        super::waydroid_profile::activate(deadline, &check)?;
        let mut startup: Option<Startup> = None;
        let mut starting = false;
        let mut retried_container = false;
        let mut thawed = false;
        let mut last_error = "Waydroid не подтвердил готовность Android.".to_owned();
        while Instant::now() < deadline {
            check()?;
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
                    if let Some(attempt) = &mut startup {
                        if let StartupState::NoListener = attempt.result(deadline)? {
                            last_error = "Системная служба Waydroid недоступна.".into();
                            if retried_container {
                                return Err(last_error);
                            }
                            // Recheck cancellation, state and bus ownership on
                            // the next poll. Never replay a store or game intent.
                            retried_container = true;
                            startup = None;
                        }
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

    pub enum AndroidRequest {
        Play { enable_windows: bool },
        Game,
    }

    /// Ask Android to check the current signers and launch a fixed destination.
    /// Only the dispatcher can be acknowledged here, never the final activity.
    pub fn request_android(entries: EntryPoints, request: AndroidRequest) -> Result<(), String> {
        let (deadline, _lock) = action()?;
        let game = matches!(request, AndroidRequest::Game);
        let package = entries.package(game);
        let mut apps = ready_apps(deadline)?;
        entries.require_active()?;
        let setup = WindowSetup::inspect(deadline)?;
        if !setup.is_ready() {
            let owner = if apps.startup.is_none()
                && matches!(
                    request,
                    AndroidRequest::Play {
                        enable_windows: true
                    }
                ) {
                session_manager_owner(deadline)
            } else {
                apps.owned_session(deadline)
            };
            let owner = owner.ok_or("Настройте окно Waydroid в разделе Google Play.")?;
            entries.require_active()?;
            apps = restart_for_windows(setup, &owner, deadline)?;
        }
        let owner = session_manager_owner(deadline).ok_or("Недоступна сессия Waydroid.")?;
        let check = || {
            entries.require_active()?;
            if session_manager_owner(deadline).as_ref() != Some(&owner) {
                return Err("Сессия Waydroid изменилась. Повторите запуск.".into());
            }
            Ok(())
        };
        let available =
            |list: &str| listed_launcher(list, &package) && listed_launcher(list, STORE);
        apps.settle_launchers(deadline, check, |list| {
            available(list) && (!game || listed(list, BRAWL_STARS.package))
        })?;
        if !available(&apps.list) {
            return Err("В профиле недоступен Google Play или компонент проверки TapShift.".into());
        }
        if game && !listed(&apps.list, BRAWL_STARS.package) {
            return Err(GAME_MISSING.into());
        }
        ready_session(apps.serial.as_deref(), deadline)?;
        check()?;
        run("waydroid", &["app", "launch", &package], deadline)?;
        check()?;
        confirm_window(&package, deadline)
    }

    fn ready_store(
        apps: &mut ReadyApps,
        user: Option<&AndroidUser>,
        deadline: Instant,
    ) -> Result<bool, String> {
        if !apps.has_store(user, deadline, || Ok(()))? {
            return Ok(false);
        }
        if let Some(user) = user {
            user.require_current(deadline)?;
        }
        Ok(true)
    }

    pub fn start_pc() -> Result<String, String> {
        let (deadline, _lock) = action()?;
        let mut apps = ready_apps(deadline)?;
        let user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        if !ready_store(&mut apps, user.as_ref(), deadline)? {
            return Ok("Android загрузился. В этой среде нет запускаемого Google Play.".into());
        }
        // Only this process can prove it started the session. A later
        // `store --verify` must treat a running session as external.
        let owner = apps.owned_session(deadline);
        let user = prepare_owned_windows(owner.as_deref(), user, deadline)?;
        Ok(if user.is_some() {
            "Android загрузился. Подпись Google Play подтверждена."
        } else {
            "Android загрузился. Найден com.android.vending. Подпись магазина не проверена."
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
        let mut apps = ready_apps(deadline)?;
        let owner = apps.owned_session(deadline);
        let check = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)
            .and_then(|user| {
                if ready_store(&mut apps, user.as_ref(), deadline)? {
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
        prepare_owned_windows(owner.as_deref(), user, deadline).map(|_| ())
    }

    fn prepare_owned_windows(
        owner: Option<&str>,
        user: Option<AndroidUser>,
        deadline: Instant,
    ) -> Result<Option<AndroidUser>, String> {
        let Some(owner) = owner else {
            return Ok(user);
        };
        let setup = WindowSetup::inspect(deadline)?;
        if setup.is_ready() {
            return Ok(user);
        }
        let (mut apps, user) =
            restart_window_session(setup, user.as_ref(), owner, deadline, || Ok(()))?;
        if !ready_store(&mut apps, user.as_ref(), deadline)? {
            return Err("После перезапуска Waydroid не нашёл Google Play.".into());
        }
        Ok(user)
    }

    fn restart_for_windows(
        setup: WindowSetup,
        owner: &str,
        deadline: Instant,
    ) -> Result<ReadyApps, String> {
        let check_owner = || {
            if session_manager_owner(deadline).as_deref() != Some(owner) {
                return Err("Сессия Waydroid изменилась во время настройки окна.");
            }
            Ok(())
        };
        check_owner()?;
        setup.apply(deadline)?;
        check_owner()?;
        stop_owned_session(owner, deadline)?;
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
        owner: &str,
        deadline: Instant,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(ReadyApps, Option<AndroidUser>), String> {
        let mut apps = restart_for_windows(setup, owner, deadline)?;
        check()?;
        let Some(previous) = previous else {
            let user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
            return Ok((apps, user));
        };
        apps.refresh_address(deadline, &check)?;
        let serial = apps.serial.as_deref().ok_or(ADDRESS_REQUIRED)?;
        let owner = session_manager_owner(deadline)
            .ok_or("Не удалось проверить сессию Waydroid после перезапуска.")?;
        let until = deadline.min(Instant::now() + SOURCE_TIMEOUT);
        // A registered transport can disappear during the controlled restart.
        // Retry only its absence, never an unauthorized/offline transport.
        while Instant::now() < until {
            check()?;
            if let Some(transport) = adb::connected_transport(serial, until)? {
                require_instance(&owner, serial, deadline)?;
                check()?;
                let user =
                    AndroidUser::new(transport, deadline.min(Instant::now() + SOURCE_TIMEOUT))?;
                if user.id != previous.id {
                    return Err(
                        "Активный профиль Android изменился после перезапуска Waydroid.".into(),
                    );
                }
                return Ok((apps, Some(user)));
            }
            pause(until);
            check()?;
            if Instant::now() >= until {
                break;
            }
            require_instance(&owner, serial, deadline)?;
        }
        Err("После перезапуска Waydroid подключение ADB не восстановилось.".into())
    }

    fn prepare_store(
        enable_windows: bool,
        require_signed: bool,
        deadline: Instant,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Option<(ReadyApps, Option<AndroidUser>)>, String> {
        let mut apps = wait_for_apps(deadline, &check)?;
        check()?;
        // Explicit consent covers the external manager present at the start
        // of this operation. Never transfer it to a replacement session.
        let owner = if enable_windows && apps.startup.is_none() {
            session_manager_owner(deadline)
        } else {
            apps.owned_session(deadline)
        };
        if enable_windows && owner.is_none() {
            return Err("Не удалось проверить владельца сессии Waydroid.".into());
        }
        if require_signed {
            apps.refresh_address(deadline, &check)?;
            apps.serial.as_ref().ok_or(ADDRESS_REQUIRED)?;
        }
        let mut user = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        if !apps.has_store(user.as_ref(), deadline, &check)? {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        let setup = WindowSetup::inspect(deadline)?;
        if !setup.is_ready() {
            let Some(owner) = owner else {
                return Ok(None);
            };
            check()?;
            (apps, user) = restart_window_session(setup, user.as_ref(), &owner, deadline, &check)?;
            if !apps.has_store(user.as_ref(), deadline, &check)? {
                return Err("После перезапуска Waydroid не нашёл Google Play.".into());
            }
        }
        Ok(Some((apps, user)))
    }

    fn signed_store(
        user: &AndroidUser,
        serial: Option<&str>,
        deadline: Instant,
    ) -> Result<PlayOpen, String> {
        if user.start_activity(STORE, Some(&BRAWL_STARS.market_url()), serial, deadline)? {
            return user.confirm_play(PlayOpen::Listing, deadline);
        }
        if !user.start_activity(STORE, None, serial, deadline)? {
            return Err("Android не подтвердил открытие Google Play.".into());
        }
        user.confirm_play(PlayOpen::Store, deadline)
    }

    pub fn open_store(enable_windows: bool, require_signed: bool) -> Result<PlayOpen, String> {
        let (deadline, _lock) = action()?;
        let require_signed = require_signed || super::waydroid_profile::experimental();
        let Some((apps, user)) =
            prepare_store(enable_windows, require_signed, deadline, || Ok(()))?
        else {
            return Ok(PlayOpen::NeedsWindows);
        };
        let serial = apps.serial.as_deref();
        if let Some(user) = user {
            signed_store(&user, serial, deadline)
        } else if require_signed || super::waydroid_profile::experimental() {
            Err("Подключение для проверки подписи Google Play потеряно. Повторите проверку.".into())
        } else {
            launch_package(STORE, serial, deadline)?;
            Ok(PlayOpen::LauncherOnly)
        }
    }

    const GAME_MISSING: &str =
        "Brawl Stars не найдена в активном профиле. Проверьте установку в Google Play.";

    fn verified_game_user(
        apps: &ReadyApps,
        user: Option<AndroidUser>,
        deadline: Instant,
    ) -> Result<AndroidUser, String> {
        if !store_available(&apps.list, user.as_ref(), deadline)? {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        let Some(user) = user else {
            return Err(if listed(&apps.list, BRAWL_STARS.package) {
                "Активный профиль Waydroid недоступен через локальный ADB. Откройте Brawl Stars в Google Play."
            } else {
                GAME_MISSING
            }.into());
        };
        verify_game(&user, deadline)?;
        Ok(user)
    }

    fn verify_game(user: &AndroidUser, deadline: Instant) -> Result<(), String> {
        match user.check_game(deadline)? {
            GameState::Play => Ok(()),
            GameState::Missing => Err(GAME_MISSING.into()),
            GameState::Unverified => Err(
                "TapShift не смог подтвердить источник установки. Проверьте игру в Google Play."
                    .into(),
            ),
            GameState::OtherInstaller => {
                Err("Android указал другого установщика Brawl Stars. Откройте Google Play.".into())
            }
            GameState::UnknownSigner => {
                Err("Не удалось подтвердить подпись Brawl Stars. Запуск отменён.".into())
            }
        }
    }

    pub fn launch_game() -> Result<(), String> {
        match launch(None)? {
            GameLaunch::Active => Ok(()),
            GameLaunch::NotListed => Err(GAME_MISSING.into()),
        }
    }

    pub enum GameLaunch {
        Active,
        NotListed,
    }

    pub fn check_and_launch(request: &Verification) -> Result<GameLaunch, String> {
        launch(Some(request))
    }

    fn launch(request: Option<&Verification>) -> Result<GameLaunch, String> {
        let check = || request.map_or(Ok(()), Verification::check);
        check()?;
        let (deadline, _lock) = action()?;
        let mut apps = wait_for_apps(deadline, check)?;
        check()?;
        apps.refresh_address(deadline, check)?;
        let connected = AndroidUser::from_existing_transport(apps.serial.as_deref(), deadline)?;
        if connected.is_none()
            && let Some(request) = request
        {
            // A launcher entry is only a reason to ask for Android's approval.
            // It cannot establish the active user, installer or signing key.
            let listed_game =
                |list: &str| listed_launcher(list, STORE) && listed(list, BRAWL_STARS.package);
            apps.settle_launchers(deadline, check, listed_game)?;
            if !game_candidate(&apps.list)? {
                return Ok(GameLaunch::NotListed);
            }
            apps.serial.as_ref().ok_or(ADDRESS_REQUIRED)?;
            let setup = WindowSetup::inspect(deadline)?;
            if !setup.is_ready() {
                let owner = apps
                    .owned_session(deadline)
                    .ok_or("Настройте окно Waydroid в разделе Google Play.")?;
                check()?;
                apps = restart_for_windows(setup, &owner, deadline)?;
                apps.settle_launchers(deadline, check, listed_game)?;
                if !game_candidate(&apps.list)? {
                    return Ok(GameLaunch::NotListed);
                }
            }
            // The one-shot launch never opens Play, and releases the private
            // server once the foreground activity has been checked.
            return with_private_link(apps, deadline, request, |link, deadline| {
                verify_game(&link.user, deadline)?;
                request.dispatch()?;
                start_game(&link.user, Some(&link.serial), deadline)
            })
            .map(|_| GameLaunch::Active);
        }
        let mut user = verified_game_user(&apps, connected, deadline)?;
        let setup = WindowSetup::inspect(deadline)?;
        if !setup.is_ready() {
            let owner = apps
                .owned_session(deadline)
                .ok_or("Настройте окно Waydroid в разделе Google Play.")?;
            user.require_current(deadline)?;
            check()?;
            let (restarted, connected) =
                restart_window_session(setup, Some(&user), &owner, deadline, check)?;
            apps = restarted;
            user = verified_game_user(&apps, connected, deadline)?;
        }
        if let Some(request) = request {
            request.dispatch()?;
        }
        start_game(&user, apps.serial.as_deref(), deadline).map(|()| GameLaunch::Active)
    }

    fn game_candidate(apps: &str) -> Result<bool, String> {
        if !listed_launcher(apps, STORE) {
            return Err("В этой среде Waydroid нет запускаемого Google Play.".into());
        }
        Ok(listed(apps, BRAWL_STARS.package))
    }

    fn start_game(
        user: &AndroidUser,
        serial: Option<&str>,
        deadline: Instant,
    ) -> Result<(), String> {
        if !user.start_activity(BRAWL_STARS.package, None, serial, deadline)? {
            return Err("Android не подтвердил запрос запуска Brawl Stars.".into());
        }
        // A launcher activity can briefly resume before native libraries
        // finish loading. Observe the package again without replaying the
        // intent or requiring the same activity after the splash screen.
        let deadline = deadline.min(Instant::now() + Duration::from_secs(15));
        user.wait_for_activity(BRAWL_STARS.package, deadline)?;
        let settle = Duration::from_secs(1);
        if deadline.saturating_duration_since(Instant::now()) <= settle {
            return Err("Не хватило времени, чтобы подтвердить запуск Brawl Stars.".into());
        }
        std::thread::sleep(settle);
        user.require_current(deadline)?;
        user.wait_for_activity(
            BRAWL_STARS.package,
            deadline.min(Instant::now() + Duration::from_secs(2)),
        )
        .map_err(|error| {
            format!(
                "Окно Brawl Stars появилось, но повторно подтвердить запуск не удалось. {error}"
            )
        })?;
        Ok(())
    }

    /// Authorization belongs to this GUI and one Waydroid instance. Never
    /// recover from a disconnect by using another device or another server.
    pub struct PlayLink {
        _server: adb::private::Server,
        owner: String,
        serial: String,
        user: AndroidUser,
    }

    fn require_instance(owner: &str, serial: &str, deadline: Instant) -> Result<(), String> {
        if session_manager_owner(deadline).as_deref() != Some(owner) {
            return Err("Сессия Waydroid изменилась. Подключение прервано.".into());
        }
        ready_session(Some(serial), deadline)?;
        if session_manager_owner(deadline).as_deref() != Some(owner) {
            return Err("Сессия Waydroid изменилась. Повторите проверку.".into());
        }
        Ok(())
    }

    impl PlayLink {
        pub fn availability(&self) -> Result<Availability, String> {
            let deadline = Instant::now() + INSPECT_TIMEOUT;
            // Inventory must not wake a frozen Android session.
            let changed = "Сессия Waydroid завершилась или изменилась. Повторите проверку.";
            if session_manager_owner(deadline).as_deref() != Some(&self.owner) {
                return Err(changed.into());
            }
            match session(deadline)? {
                Session::Frozen => return Ok(Availability::Frozen),
                Session::Running { serial: Some(addr) } if addr == self.serial => (),
                _ => return Err(changed.into()),
            }
            self.user.require_current(deadline)?;
            user_inventory("", Some(&self.user), deadline)
        }

        fn check(&self, deadline: Instant) -> Result<(), String> {
            require_instance(&self.owner, &self.serial, deadline)?;
            self.user.require_current(deadline)?;
            if !self.user.check_store(deadline)? {
                return Err("В этом профиле нет запускаемого Google Play.".into());
            }
            if !WindowSetup::inspect(deadline)?.is_ready() {
                return Err("Параметры окна Waydroid изменились. Настройте окно заново.".into());
            }
            Ok(())
        }

        pub fn open_store(&self) -> Result<PlayOpen, String> {
            let (deadline, _lock) = action()?;
            self.check(deadline)?;
            signed_store(&self.user, Some(&self.serial), deadline)
        }

        pub fn launch_game(&self) -> Result<(), String> {
            let (deadline, _lock) = action()?;
            self.check(deadline)?;
            verify_game(&self.user, deadline)?;
            start_game(&self.user, Some(&self.serial), deadline)
        }
    }

    type PromptHandler = Box<dyn FnOnce(&str) + Send>;

    // The GUI may cancel a pending authorization, but cannot take back an
    // activity start. Only one of these two transitions may win the race.
    #[derive(Default)]
    pub struct Verification {
        state: AtomicU8,
        fingerprint: OnceLock<String>,
        on_prompt: std::sync::Mutex<Option<PromptHandler>>,
    }

    impl Verification {
        const PENDING: u8 = 0;
        const CANCELLED: u8 = 1;
        const DISPATCHED: u8 = 2;

        pub fn with_prompt(handler: impl FnOnce(&str) + Send + 'static) -> Self {
            Self {
                on_prompt: std::sync::Mutex::new(Some(Box::new(handler))),
                ..Self::default()
            }
        }

        fn announce(&self, fingerprint: String) -> Result<(), String> {
            self.check()?;
            self.fingerprint
                .set(fingerprint)
                .map_err(|_| "Проверка ADB уже начата.")?;
            let notify = self
                .on_prompt
                .lock()
                .map_err(|_| "Проверка ADB прервана.")?
                .take();
            if let Some(handler) = notify {
                handler(self.fingerprint.get().expect("public fingerprint was set"));
            }
            self.check()
        }

        pub fn fingerprint(&self) -> Option<&str> {
            self.fingerprint.get().map(String::as_str)
        }

        pub fn pending(&self) -> bool {
            self.state.load(Ordering::Relaxed) == Self::PENDING
        }

        pub fn cancelled(&self) -> bool {
            self.state.load(Ordering::Relaxed) == Self::CANCELLED
        }

        pub fn cancel(&self) {
            let _ = self.state.compare_exchange(
                Self::PENDING,
                Self::CANCELLED,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }

        fn dispatch(&self) -> Result<(), String> {
            self.state
                .compare_exchange(
                    Self::PENDING,
                    Self::DISPATCHED,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .map(|_| ())
                .map_err(|_| "Разовая проверка отменена.".to_owned())
        }

        fn check(&self) -> Result<(), String> {
            if self.cancelled() {
                Err("Разовая проверка отменена.".into())
            } else {
                Ok(())
            }
        }
    }

    pub fn connect_play(
        enable_windows: bool,
        request: &Verification,
    ) -> Result<(Option<PlayLink>, PlayOpen), String> {
        request.check()?;
        let (deadline, _lock) = action()?;
        let Some((apps, connected)) =
            prepare_store(enable_windows, true, deadline, || request.check())?
        else {
            return Err("Для настройки окна Waydroid нужен перезапуск. Обновите статус.".into());
        };
        if let Some(user) = connected {
            // A cold start can make an already authorized transport visible
            // only after the user chose verification. prepare_store checked
            // Play on it. Do not start a second server or claim ownership.
            user.require_current(deadline)?;
            request.dispatch()?;
            let opened = signed_store(&user, apps.serial.as_deref(), deadline)?;
            return Ok((None, opened));
        }
        with_private_link(apps, deadline, request, |link, deadline| {
            request.dispatch()?;
            signed_store(&link.user, Some(&link.serial), deadline)
        })
        .map(|(link, opened)| (Some(link), opened))
    }

    fn with_private_link<T>(
        mut apps: ReadyApps,
        deadline: Instant,
        request: &Verification,
        action: impl FnOnce(&PlayLink, Instant) -> Result<T, String>,
    ) -> Result<(PlayLink, T), String> {
        let check = || request.check();
        check()?;
        apps.refresh_address(deadline, check)?;
        let owner =
            session_manager_owner(deadline).ok_or("Не удалось проверить сессию Waydroid.")?;
        let serial = apps.serial.ok_or(ADDRESS_REQUIRED)?;
        if property("ro.adb.secure", deadline)? != "1" {
            return Err(
                "Waydroid не подтвердил обязательную авторизацию ADB. Подключение отменено.".into(),
            );
        }
        require_instance(&owner, &serial, deadline)?;
        check()?;
        let previous = property("waydroid.active_apps", deadline)?;
        // A cold Waydroid hides the RSA dialog with no active apps.
        // Single-window HWC omits SystemUI layers without an app task.
        // Select the system surface only for the confirmation, without
        // launching the Android home activity or expanding notifications.
        let prompt = if property(MULTI_WINDOWS, deadline)? == "true" {
            "com.android.systemui"
        } else {
            "Waydroid"
        };
        let deadline = Instant::now() + READY_TIMEOUT;
        let result = (|| {
            let (server, transport) =
                adb::private::Server::connect(&serial, deadline, check, |fingerprint| {
                    require_instance(&owner, &serial, deadline)?;
                    request.announce(fingerprint)?;
                    run(
                        "waydroid",
                        &["prop", "set", "waydroid.active_apps", prompt],
                        deadline,
                    )?;
                    confirm_window(prompt, deadline)
                })?;
            check()?;
            require_instance(&owner, &serial, deadline)?;
            let user = AndroidUser::new(transport, deadline.min(Instant::now() + SOURCE_TIMEOUT))?;
            let link = PlayLink {
                _server: server,
                owner: owner.clone(),
                serial: serial.clone(),
                user,
            };
            link.check(deadline)?;
            check()?;
            let result = action(&link, deadline)?;
            check()?;
            Ok((link, result))
        })();
        if result.is_err() {
            let deadline = Instant::now() + SOURCE_TIMEOUT;
            if session_manager_owner(deadline).as_deref() == Some(&owner)
                && matches!(session(deadline),Ok(Session::Running{serial:Some(addr)}) if addr==serial)
                && property("waydroid.active_apps", deadline).as_deref() == Ok(prompt)
            {
                let _ = run(
                    "waydroid",
                    &["prop", "set", "waydroid.active_apps", &previous],
                    deadline,
                );
            }
        }
        result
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
        fn android_and_host_check_the_same_store_and_game() {
            let java = include_str!("../tools/waydroid-launch/Open.java");
            let manifest = include_str!("../tools/waydroid-launch/AndroidManifest.xml");
            for (field, value) in [
                ("STORE", STORE),
                ("GAME", BRAWL_STARS.package),
                ("GOOGLE", PLAY_SIGNER),
                ("SUPERCELL", BRAWL_SIGNER),
            ] {
                assert!(java.contains(&format!("String {field} = \"{value}\";")));
            }
            for package in [STORE, BRAWL_STARS.package] {
                assert!(manifest.contains(&format!("<package android:name=\"{package}\"")));
            }
            assert!(!manifest.contains("<uses-permission"));
        }

        #[test]
        fn a_prompt_belongs_to_a_single_pending_request() {
            let request = Verification::with_prompt(|fingerprint| assert_eq!(fingerprint, "A"));
            assert_eq!(request.fingerprint(), None);
            request.announce("A".into()).unwrap();
            assert!(request.announce("B".into()).is_err());
            assert_eq!(request.fingerprint(), Some("A"));
            let next = Verification::default();
            next.cancel();
            assert!(next.announce("C".into()).is_err());
            assert!(next.fingerprint().is_none());
        }

        #[test]
        fn cancelled_connection_never_starts_waydroid() {
            let cancelled = Verification::default();
            cancelled.cancel();
            assert!(check_and_launch(&cancelled).is_err());
            assert!(cancelled.dispatch().is_err());
            assert!(matches!(connect_play(false,&cancelled),Err(msg) if msg.contains("отменена")));
            let result = wait_for_apps(Instant::now() + Duration::from_secs(2), || {
                Err("cancelled".to_owned())
            });
            assert!(matches!(result,Err(msg) if msg=="cancelled"));
        }

        #[test]
        fn cancelling_after_dispatch_cannot_report_a_cancelled_launch() {
            let request = Verification::default();
            assert!(request.pending());
            request.dispatch().unwrap();
            request.cancel();
            assert!(!request.pending() && !request.cancelled());
            assert!(request.dispatch().is_err());
        }

        #[test]
        fn only_request_game_authorization_for_an_exact_game_and_play_launcher() {
            let store = "packageName: com.android.vending\ncategories:\n\tandroid.intent.category.LAUNCHER\n";
            let game = "packageName: com.supercell.brawlstars";
            assert!(!game_candidate(store).unwrap());
            assert!(game_candidate(game).is_err());
            assert!(!game_candidate(&format!("{store}{game}.extra")).unwrap());
            assert!(game_candidate(&format!("{store}{game}")).unwrap());
        }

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
        fn activity_filter_keeps_the_focused_game_and_excludes_history() {
            let filter = RESUMED_ACTIVITIES
                .strip_prefix("dumpsys activity activities | ")
                .unwrap();
            let dump = "    Hist #0: ActivityRecord{aaa u0 com.other/.Main t1}
    topResumedActivity=ActivityRecord{bbb u0 com.android.vending/.Main t2}
  ResumedActivity: ActivityRecord{ccc u0 com.supercell.brawlstars/.Game t3}";
            let command = format!("printf '%s\\n' \"$1\" | {filter}");
            let output = std::process::Command::new("sh")
                .args(["-c", &command, "fixture", dump])
                .output()
                .unwrap();
            assert!(output.status.success());
            let text = String::from_utf8(output.stdout).unwrap();
            assert_eq!(text.lines().count(), 2);
            assert!(!text.contains("Hist"));
            assert_eq!(
                adb::resumed_activity(&text, 0, BRAWL_STARS.package),
                Some(".Game")
            );
            assert!(adb::resumed_activity(&text, 0, STORE).is_none());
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
        fn signature_is_scoped_to_the_exact_package_and_single_public_certificate() {
            let reply = format!(
                "  com.android.vending:\r\n    ID: example\r\n    Signatures: [{PLAY_SIGNER}]\r\n    Domain verification state:\r\n      play.google.com: system_configured\r\n"
            );
            let play_signer_matches = |text: &str| signer_matches(text, STORE, PLAY_SIGNER);
            assert!(play_signer_matches(&reply));
            assert!(play_signer_matches(&reply.replace(
                "Domain verification state:",
                "Invalid autoVerify domains:\n      bad_host\n    Domain verification state:"
            )));
            let game = reply
                .replace(STORE, BRAWL_STARS.package)
                .replace(PLAY_SIGNER, BRAWL_SIGNER);
            assert!(signer_matches(&game, BRAWL_STARS.package, BRAWL_SIGNER));
            assert!(!signer_matches(&game, BRAWL_STARS.package, PLAY_SIGNER));
            assert!(!signer_matches(&game, STORE, BRAWL_SIGNER));
            assert!(play_signer_matches(
                &reply.replace(PLAY_SIGNER, &PLAY_SIGNER.to_ascii_lowercase())
            ));
            for wrong in [
                String::new(),
                "  com.android.vending:\n".into(),
                "Unknown command: get-app-links".into(),
                reply.replace(STORE, "com.android.vending.other"),
                reply.replace("F0:FD:", "11:FD:"),
                reply.replace(PLAY_SIGNER, &format!("{PLAY_SIGNER}, {PLAY_SIGNER}")),
                reply.replace("Signatures:", "unrelated.package:\nSignatures:"),
                format!("{reply}Signatures: [{PLAY_SIGNER}]"),
                format!("{reply}{reply}"),
            ] {
                assert!(!play_signer_matches(&wrong), "{wrong:?}");
            }
        }

        #[test]
        fn waydroid_launcher_category_must_belong_to_the_store() {
            let store =
                "Name: Google Play Store\r\npackageName: com.android.vending\r\ncategories:\r\n";
            let launcher = "\tandroid.intent.category.LAUNCHER\r\n";
            assert!(listed_launcher(
                &format!("{store}\tandroid.intent.category.DEFAULT\n{launcher}"),
                STORE
            ));
            assert!(!listed_launcher(
                &format!(
                    "{store}\tandroid.intent.category.INFO\npackageName: other\ncategories:\n{launcher}"
                ),
                STORE
            ));
            assert!(!listed_launcher(
                &format!("{store}\tandroid.intent.category.LAUNCHER.extra"),
                STORE
            ));
        }

        #[test]
        fn package_listing_uses_exact_names() {
            let list = "Name: Brawl Stars\npackageName: com.supercell.brawlstars.extra\npackageName: com.android.vending\ncategories:";
            assert!(!listed(list, BRAWL_STARS.package));
            assert!(listed(list, STORE));
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{
    AndroidRequest, Availability, EntryInventory, GameLaunch, GameState, PlayLink, PlayOpen,
    PlayState, Verification, availability, check_and_launch, check_arm64, connect_play,
    entry_inventory, launch_game, open_setup, open_store, report, request_android, run_probe,
    start_pc,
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
