#[cfg(target_os = "linux")]
use crate::runtime;
use crate::{official, phone};

pub struct Status {
    pub game: String,
    pub launch_label: Option<&'static str>,
    pub local_store: bool,
    pub phone_setup: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Desktop,
    Phone,
}

impl Target {
    pub fn inspect(self) -> Result<Status, String> {
        match self {
            Self::Desktop => inspect(),
            Self::Phone => inspect_phone(),
        }
    }

    pub fn launch(self) -> Result<(), String> {
        match self {
            Self::Desktop => launch(),
            Self::Phone => phone::launch(),
        }
    }

    pub fn open_store(self) -> Result<(), String> {
        match self {
            Self::Desktop => local_store(),
            Self::Phone => phone::open_store(),
        }
    }
}

fn inspect_phone() -> Result<Status, String> {
    use phone::{Availability, GameState};
    Ok(match phone::availability()? {
        Availability::NeedsTools(reason) => Status {
            game: reason,
            launch_label: None,
            local_store: false,
            phone_setup: true,
        },
        Availability::Connected { store, game } => {
            let (message, launch_label) = if !store {
                ("На телефоне нет доступного приложения Google Play.", None)
            } else {
                match game {
                    GameState::Uninstalled => (
                        "Установите Brawl Stars через Google Play на телефоне.",
                        None,
                    ),
                    GameState::FromPlay => (
                        "Brawl Stars установлена через Google Play. Для игры используйте экран телефона.",
                        Some("Запустить и вывести экран"),
                    ),
                    GameState::OtherSource => (
                        "Android сообщает другой источник установки. Нужна версия из Google Play.",
                        None,
                    ),
                    GameState::UnknownSource => (
                        "Android не подтвердил установку Brawl Stars через Google Play.",
                        None,
                    ),
                }
            };
            Status {
                game: message.into(),
                launch_label,
                local_store: store,
                phone_setup: false,
            }
        }
    })
}

#[cfg(target_os = "linux")]
pub fn inspect() -> Result<Status, String> {
    use runtime::{Availability, GameState};
    Ok(match runtime::availability()? {
        Availability::Stopped | Availability::Frozen => Status {
            game: "Android-среда в режиме ожидания. При запуске TapShift проверит наличие игры."
                .into(),
            launch_label: Some("Открыть Brawl Stars"),
            local_store: true,
            phone_setup: false,
        },
        Availability::Running { store, game } => {
            let (message, ready) = if !store {
                ("В этой Android-среде нет Google Play.", false)
            } else {
                match game {
                    GameState::Missing => (
                        "Игра не установлена. Откройте Google Play для установки.",
                        false,
                    ),
                    GameState::Play => ("Игра установлена через Google Play.", true),
                    GameState::Unverified => (
                        "Источник установки игры неизвестен. Откройте страницу Brawl Stars в Google Play.",
                        false,
                    ),
                    GameState::OtherInstaller => (
                        "Среда указала другой источник установки. Нужна версия из Google Play.",
                        false,
                    ),
                }
            };
            Status {
                game: message.into(),
                launch_label: ready.then_some("Запустить Brawl Stars"),
                local_store: store,
                phone_setup: false,
            }
        }
    })
}

#[cfg(windows)]
pub fn inspect() -> Result<Status, String> {
    let found = official::game_shortcut_available()?;
    Ok(Status {
        game: if found { "Найден игровой ярлык Google Play Games." } else {
            "Поддерживаемый ярлык не найден. Проверьте доступность Brawl Stars в Google Play Games на этом ПК. Для установленной игры можно создать ярлык в клиенте Google."
        }.into(),
        launch_label: found.then_some("Запустить Brawl Stars"),
        local_store: false,
        phone_setup: false,
    })
}

pub fn launch() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return runtime::launch_game();
    #[cfg(windows)]
    return official::launch_game();
}

pub fn launch_message() -> &'static str {
    #[cfg(target_os = "linux")]
    return "Android подтвердил активность Brawl Stars.";
    #[cfg(windows)]
    return "Запрос запуска передан Google Play Игры для ПК.";
}

pub fn local_store() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return runtime::open_store();
    #[cfg(windows)]
    return official::open_play();
}

pub fn open_web() -> Result<(), String> {
    official::open_play()
}

#[cfg(windows)]
pub use official::open_windows_store;
