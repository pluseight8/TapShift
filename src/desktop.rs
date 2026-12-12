#[cfg(target_os = "linux")]
use crate::runtime;
use crate::{official, phone};
#[cfg(windows)]
pub use official::WindowsStore;

pub struct Status {
    pub game: String,
    pub launch_label: Option<&'static str>,
    pub store: Store,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Store {
    Open,
    Unavailable,
    PreparePhone,
    #[cfg(windows)]
    Windows(WindowsStore),
    #[cfg(target_os = "linux")]
    PreparePc,
    #[cfg(target_os = "linux")]
    CheckOnOpen,
    #[cfg(target_os = "linux")]
    EnableWindows,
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

    pub fn open_store(self) -> Result<&'static str, String> {
        match self {
            Self::Desktop => local_store(),
            Self::Phone => phone::open_store()
                .map(|()| "Google Play открыт на телефоне. Продолжите установку там."),
        }
    }
}

fn inspect_phone() -> Result<Status, String> {
    use phone::{Availability, GameState};
    Ok(match phone::availability()? {
        Availability::NeedsTools(reason) => Status {
            game: reason,
            launch_label: None,
            store: Store::PreparePhone,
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
                store: if store {
                    Store::Open
                } else {
                    Store::Unavailable
                },
            }
        }
    })
}

#[cfg(target_os = "linux")]
pub fn inspect() -> Result<Status, String> {
    runtime::availability().map(waydroid_status)
}

#[cfg(target_os = "linux")]
fn waydroid_status(availability: runtime::Availability) -> Status {
    use runtime::{Availability, GameState, PlayState};
    match availability {
        Availability::Uninitialized => Status {
            game: "Установите Android с Google Apps в разделе Google Play.".into(),
            launch_label: None,
            store: Store::PreparePc,
        },
        Availability::Stopped | Availability::Frozen => Status {
            game: "TapShift запустит или возобновит Android и проверит установку игры.".into(),
            launch_label: Some("Проверить и запустить"),
            store: Store::CheckOnOpen,
        },
        Availability::Running {
            store,
            game,
            windows,
        } => {
            let (message, ready) = if store == PlayState::Missing {
                ("В этой Android-среде нет Google Play.", false)
            } else {
                match game {
                    GameState::Missing => ("Игра недоступна. Проверьте её в Google Play.", false),
                    GameState::Play if windows && store == PlayState::Signed => (
                        "Подписи игры и магазина подтверждены. Игра установлена через Google Play.",
                        true,
                    ),
                    GameState::Play => (
                        "Игра установлена. Настройте окно Waydroid в разделе Google Play.",
                        false,
                    ),
                    GameState::Unverified => (
                        "Источник установки не подтверждён. Проверьте игру в официальном Google Play.",
                        false,
                    ),
                    GameState::UnknownSigner => (
                        "Не удалось подтвердить подпись Brawl Stars. Запуск недоступен.",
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
                store: match (store, windows) {
                    (PlayState::Missing, _) => Store::Unavailable,
                    (_, false) => Store::EnableWindows,
                    (PlayState::LauncherOnly, true) => Store::CheckOnOpen,
                    (PlayState::Signed, true) => Store::Open,
                },
            }
        }
    }
}

#[cfg(windows)]
pub fn inspect() -> Result<Status, String> {
    let (store, shortcut) = match official::windows_store() {
        Ok(store) => (
            Store::Windows(store),
            store
                .require_client()
                .and_then(|()| official::game_shortcut_available()),
        ),
        Err(error) => (Store::Unavailable, Err(error)),
    };
    let (game, launch_label) = match shortcut {
        Ok(true) => ("Найден игровой ярлык Google Play Games.".into(), Some("Запустить Brawl Stars")),
        Ok(false) => ("Поддерживаемый ярлык не найден. Проверьте доступность Brawl Stars в Google Play Games на этом ПК. Для установленной игры можно создать ярлык в клиенте Google.".into(), None),
        Err(error) => (error, None),
    };
    Ok(Status {
        game,
        launch_label,
        store,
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

pub fn local_store() -> Result<&'static str, String> {
    #[cfg(target_os = "linux")]
    return open_pc_store(false);
    #[cfg(windows)]
    return official::windows_store()?.open();
}

#[cfg(target_os = "linux")]
fn open_pc_store(enable_windows: bool) -> Result<&'static str, String> {
    match runtime::open_store(enable_windows)? {
        runtime::PlayOpen::SignIn => {
            Ok("Google Play открыл экран входа. Доступность Brawl Stars пока неизвестна.")
        }
        runtime::PlayOpen::Listing => {
            Ok("Запрос на открытие карточки Brawl Stars передан Google Play.")
        }
        runtime::PlayOpen::Store => {
            Ok("Запрос на открытие Google Play передан. В магазине найдите Brawl Stars.")
        }
        runtime::PlayOpen::LauncherOnly => Ok(
            "Запрос передан Waydroid. Подпись магазина не проверена. В магазине найдите Brawl Stars только если доверяете его источнику.",
        ),
        runtime::PlayOpen::NeedsWindows => Err(
            "Настройте окно Waydroid в TapShift или командой tapshift store --enable-windows."
                .into(),
        ),
    }
}

#[cfg(target_os = "linux")]
pub fn prepare_pc() -> Result<&'static str, String> {
    runtime::open_setup().map(|()| "Android загрузился. Найдена точка запуска магазина.")
}

#[cfg(target_os = "linux")]
pub fn setup_play_windows() -> Result<&'static str, String> {
    open_pc_store(true)
}

pub fn open_web() -> Result<(), String> {
    official::open_play()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use runtime::{Availability, GameState, PlayState};

    #[test]
    fn offers_a_checked_game_launch_when_android_is_inactive() {
        for availability in [Availability::Stopped, Availability::Frozen] {
            let status = waydroid_status(availability);
            assert_eq!(status.launch_label, Some("Проверить и запустить"));
            assert!(matches!(status.store, Store::CheckOnOpen));
        }
        assert!(
            waydroid_status(Availability::Uninitialized)
                .launch_label
                .is_none()
        );
        for game in [
            GameState::Missing,
            GameState::OtherInstaller,
            GameState::Unverified,
            GameState::UnknownSigner,
        ] {
            assert!(
                waydroid_status(Availability::Running {
                    store: PlayState::Signed,
                    game,
                    windows: true,
                })
                .launch_label
                .is_none()
            );
        }
    }

    #[test]
    fn only_a_signed_store_is_offered_directly_from_the_game_page() {
        let status = |store| {
            waydroid_status(Availability::Running {
                store,
                game: GameState::Missing,
                windows: true,
            })
        };
        assert!(matches!(
            status(PlayState::LauncherOnly).store,
            Store::CheckOnOpen
        ));
        assert!(matches!(status(PlayState::Signed).store, Store::Open));
        assert!(matches!(
            status(PlayState::Missing).store,
            Store::Unavailable
        ));
    }
}
