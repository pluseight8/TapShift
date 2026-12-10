use crate::official;
#[cfg(target_os = "linux")]
use crate::runtime;

pub struct Status {
    pub game: String,
    pub launch_label: Option<&'static str>,
    pub local_store: bool,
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
                        "Игра установлена. Среда не сообщает источник установки.",
                        true,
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
    })
}

pub fn launch() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return runtime::launch_game();
    #[cfg(windows)]
    return official::launch_game();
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
