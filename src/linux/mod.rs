//! Linux front end for the administrator-provisioned Android profile.
mod activation;
#[cfg(feature = "desktop")]
pub mod install;
mod layer;
mod registration;
mod relay;
mod service;

use self::{
    activation::{begin, dispatch, display},
    registration::{Panel, Profile},
    service::{Service, State},
};
use crate::Destination;
#[cfg(feature = "desktop")]
pub use activation::GameMissing;
use anyhow::{Context, Result, bail, ensure};
pub use registration::Source;
use rustix::fs::OFlags;
use std::{
    env,
    fs::{self, OpenOptions},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

pub fn stage(images: &str, layer: &str, target: &str) -> Result<()> {
    layer::prepare(images.as_ref(), layer.as_ref(), target.as_ref())
}

pub struct Status {
    pub message: &'static str,
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub running: bool,
}

impl std::fmt::Display for Status {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.message)
    }
}

pub fn status(source: &Source) -> Result<Status> {
    let profile = source.profile()?;
    let (message, running) = if profile.active {
        let (state, display) = Service::connect()?.inspect(&profile.identity)?;
        match state {
            State::Idle => ("Профиль подключён. Сеанс Android остановлен.", false),
            State::Booting => ("Android меняет состояние.", false),
            State::Ready { .. } if profile.panel == Panel::Direct => (
                "Подключён сенсорный экран прежнего профиля. Для управления с ПК обновите системный компонент TapShift.",
                true,
            ),
            State::Ready { pid, .. } if !relay::foreground::online(display.as_deref(), pid) => (
                "Новое управление пока не подключено. Остановите Android и снова откройте Google Play.",
                true,
            ),
            State::Ready { frozen: true, .. } => {
                ("Android приостановлен. Можно продолжить сеанс.", true)
            }
            State::Ready { frozen: false, .. } => ("Android работает.", true),
        }
    } else {
        (
            "Профиль подключён. Android запустится при открытии приложения.",
            false,
        )
    };
    Ok(Status { message, running })
}

struct Lock(fs::File);

impl Lock {
    fn acquire(path: PathBuf, busy: &'static str) -> Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == rustix::process::getuid().as_raw(),
            "Проверьте владельца файла блокировки TapShift."
        );
        file.try_lock().context(busy)?;
        Ok(Self(file))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Linux flock follows the open file description. An unrelated
        // concurrent fork holds a copy until exec, even with O_CLOEXEC.
        // Release ownership before closing our descriptor.
        let _ = self.0.unlock();
    }
}

fn exclusive(runtime: &std::path::Path) -> Result<Lock> {
    Lock::acquire(
        runtime.join("tapshift-open.lock"),
        "TapShift уже меняет состояние Android.",
    )
}

pub fn open(
    source: &Source,
    destination: Destination,
    update: impl Fn(&'static str),
) -> Result<&'static str> {
    let (runtime, screen) = display()?;
    let _guard = exclusive(&runtime)?;

    update("Проверяю профиль Android…");
    let profile = source.profile()?;
    if !profile.active {
        update("Подготавливаю ARM64 и графику…")
    }
    let identity = source.activate(profile)?;
    let service = Service::connect()?;
    let mut state = service.state(&identity)?;
    let starting = state == State::Idle;
    if starting {
        update("Запускаю Android…");
        begin(&identity, &runtime, &screen)?;
    }
    let started = Instant::now();
    let pid = loop {
        if let State::Ready { pid, frozen } = state {
            if frozen {
                update("Возобновляю Android…");
                service.resume(&identity, pid)?;
            }
            break pid;
        }
        if starting && state == State::Idle && started.elapsed() >= Duration::from_secs(2) {
            ensure!(
                service.broker_active(),
                "Служба сеанса TapShift остановилась во время запуска Android."
            );
        }
        ensure!(
            started.elapsed() < Duration::from_secs(45),
            "Android не запустился за 45 секунд. Проверьте службу сеанса Waydroid."
        );
        thread::sleep(Duration::from_millis(200));
        state = service.state(&identity)?;
    };
    update("Проверяю приложения в Android…");
    dispatch(&service, &identity, pid, destination)?;
    let (state, session_display) = service.inspect(&identity)?;
    if !matches!(state,State::Ready{pid:actual,..} if actual==pid) {
        bail!("Сеанс Android завершился до подтверждения запроса.");
    }
    update("Жду окно приложения…");
    if relay::foreground::confirm(&runtime, session_display.as_deref(), pid, destination) {
        return Ok(match destination {
            Destination::Play => "Окно Google Play открыто. Доступность игры определяет магазин.",
            Destination::Game => "Окно Brawl Stars открыто. Нажмите F8 или Start для управления.",
        });
    }
    Ok(match destination {
        Destination::Play => "Запрос передан Android. Доступность игры покажет Google Play.",
        Destination::Game => "Попросил Android проверить источник установки и открыть Brawl Stars.",
    })
}

pub fn stop(source: &Source) -> Result<&'static str> {
    let (runtime, _) = display()?;
    let _guard = exclusive(&runtime)?;
    let profile = source.profile()?;
    if !profile.active {
        return Ok("Сеанс Android уже остановлен.");
    }
    let service = Service::connect()?;
    if service.state(&profile.identity)? == State::Idle {
        return Ok("Сеанс Android уже остановлен.");
    }
    let temporary = service.temporary_active();
    service.stop(&profile.identity)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        thread::sleep(Duration::from_millis(200));
        let selected = profile.identity.home_active()?;
        // A temporary supervisor also restores the stock service. Waiting
        // only for Idle would let the next click race against its teardown.
        let stopped = if temporary {
            !selected && !service.temporary_active()
        } else {
            !selected || matches!(service.state(&profile.identity), Ok(State::Idle))
        };
        if stopped && !service.broker_active() {
            return Ok("Сеанс Android остановлен. Данные профиля сохранены.");
        }
    }
    bail!("Android ещё завершает работу. Обновите состояние через несколько секунд.")
}

/// Keep the same D-Bus contract as the distribution session, with only
/// the services needed to show the two applications.
pub fn session() -> Result<()> {
    let (runtime, real) = display()?;
    let profile = Profile::discover()?;
    ensure!(
        profile.active
            && env::var_os("XDG_DATA_HOME").map(PathBuf::from).as_ref()
                == Some(&profile.identity.home),
        "Для сеанса не выбран активный профиль."
    );
    let service = Service::connect()?;
    ensure!(
        service.state(&profile.identity)? == State::Idle,
        "Android уже запущен."
    );
    let data = profile.identity.home.join("waydroid");
    for path in [&data, &data.join("data")] {
        match fs::symlink_metadata(path) {
            Ok(meta) => ensure!(
                meta.is_dir() && meta.uid() == rustix::process::getuid().as_raw(),
                "Данные профиля должны находиться в обычном каталоге."
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o700).create(path)?
            }
            Err(e) => return Err(e.into()),
        }
    }
    if profile.panel != Panel::None {
        ensure!(
            real == "wayland-0",
            "Для подключённой сенсорной панели нужен её сеанс Wayland."
        );
    }
    if profile.panel == Panel::Direct {
        // The old system service verifies a direct bind of wayland-0
        // before Android init. Do not substitute any other socket for it.
        return service.serve(&profile.identity, &runtime, real, None);
    }
    if let Panel::Relay(name) = profile.panel {
        ensure!(
            env::var_os("RUNTIME_DIRECTORY").map(PathBuf::from) == Some(runtime.join(name)),
            "Служба ввода не привязана к выбранному сенсорному экрану."
        );
    }
    let (target, child) = relay::start(&runtime)?;
    service.serve(&profile.identity, &runtime, target, Some(child))
}

pub fn input_worker() -> Result<()> {
    relay::run()
}
