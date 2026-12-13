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
    AndroidChecks(runtime::EntryInventory),
    #[cfg(target_os = "linux")]
    EnableWindows {
        signed: bool,
    },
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

    pub fn launch(self) -> Result<&'static str, String> {
        match self {
            Self::Desktop => launch(),
            Self::Phone => phone::launch()
                .map(|()| "Процесс трансляции запущен. Управление остаётся на телефоне."),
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
    if let Some(entries) = runtime::waydroid_profile::entry_points()? {
        return runtime::entry_inventory(&entries).map(entry_status);
    }
    runtime::availability().map(waydroid_status)
}

#[cfg(target_os = "linux")]
fn entry_status(inventory: runtime::EntryInventory) -> Status {
    use runtime::EntryInventory::*;
    let message = match inventory {
        NeedsWindows => "Настройте окно Waydroid в разделе Google Play.",
        GameMissing => "В профиле нет Brawl Stars. Откройте карточку игры в Google Play.",
        GameListed => "Перед запуском Android проверит подписи и источник установки игры.",
        Sleeping => "TapShift возобновит Android и проверит установку Brawl Stars из Google Play.",
    };
    Status {
        game: message.into(),
        launch_label: matches!(inventory, Sleeping | GameListed).then_some("Проверить и запустить"),
        store: Store::AndroidChecks(inventory),
    }
}

#[cfg(target_os = "linux")]
pub fn linked_status(availability: runtime::Availability) -> Result<Status, String> {
    // A changed session needs a new, explicit decision before any setup or restart.
    match availability {
        runtime::Availability::Frozen
        | runtime::Availability::Running {
            store: runtime::PlayState::Signed,
            windows: true,
            ..
        } => Ok(waydroid_status(availability)),
        _ => Err("Состояние Waydroid изменилось. Повторите проверку Google Play.".into()),
    }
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
            let (message, launch_label) = if store == PlayState::Missing {
                ("В этой Android-среде нет Google Play.", None)
            } else {
                match game {
                    GameState::Missing => (
                        "В этом профиле Android игра не найдена. Проверьте установку в Google Play.",
                        None,
                    ),
                    GameState::Play if windows && store == PlayState::Signed => (
                        "Подписи игры и магазина подтверждены. Игра установлена через Google Play.",
                        Some("Запустить Brawl Stars"),
                    ),
                    GameState::Play => (
                        "Игра установлена. Настройте окно Waydroid в разделе Google Play.",
                        None,
                    ),
                    GameState::Unverified if store == PlayState::LauncherOnly && windows => (
                        "Waydroid видит Brawl Stars. Перед запуском проверим подписи и источник установки.",
                        Some("Проверить и запустить"),
                    ),
                    GameState::Unverified => (
                        "Источник установки не подтверждён. Проверьте игру в официальном Google Play.",
                        None,
                    ),
                    GameState::UnknownSigner => (
                        "Не удалось подтвердить подпись Brawl Stars. Запуск недоступен.",
                        None,
                    ),
                    GameState::OtherInstaller => (
                        "Среда указала другой источник установки. Нужна версия из Google Play.",
                        None,
                    ),
                }
            };
            Status {
                game: message.into(),
                launch_label,
                store: match (store, windows) {
                    (PlayState::Missing, _) => Store::Unavailable,
                    (_, false) => Store::EnableWindows {
                        signed: store == PlayState::Signed,
                    },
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

pub fn launch() -> Result<&'static str, String> {
    #[cfg(target_os = "linux")]
    {
        if let Some(entries) = runtime::waydroid_profile::entry_points()? {
            eprintln!("{PRIVATE_WARNING}");
            runtime::request_android(entries, runtime::AndroidRequest::Game)?;
            return Ok("Запрос на проверку и запуск Brawl Stars передан Android.");
        }
        runtime::launch_game().map(|()| launch_message())
    }
    #[cfg(windows)]
    return official::launch_game().map(|()| launch_message());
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
pub const PRIVATE_WARNING: &str = "Тестовый профиль ARM64. Сертификация устройства не подтверждена. Не используйте основной аккаунт.";

#[cfg(target_os = "linux")]
pub fn verified_pc_store(enable_windows: bool) -> Result<&'static str, String> {
    if runtime::waydroid_profile::experimental() {
        eprintln!("{PRIVATE_WARNING}");
    }
    // Drop the CLI's temporary connection after confirming the foreground activity.
    let request = runtime::Verification::with_prompt(|fingerprint| {
        eprintln!(
            "Отпечаток ADB для этой проверки\n{fingerprint}\nРазрешите отладку только при совпадении. Оставьте «Всегда разрешать» выключенным."
        );
    });
    runtime::connect_play(enable_windows, &request)
        .and_then(|(_, opened)| linked_store_message(opened))
}

#[cfg(target_os = "linux")]
pub fn request_profile_store(enable_windows: bool) -> Result<Option<&'static str>, String> {
    let Some(entries) = runtime::waydroid_profile::entry_points()? else {
        return Ok(None);
    };
    eprintln!("{PRIVATE_WARNING}");
    runtime::request_android(entries, runtime::AndroidRequest::Play { enable_windows })?;
    Ok(Some(
        "Запрос на проверку Google Play и открытие карточки Brawl Stars передан Android.",
    ))
}

#[cfg(target_os = "linux")]
fn open_pc_store(enable_windows: bool) -> Result<&'static str, String> {
    if let Some(message) = request_profile_store(enable_windows)? {
        return Ok(message);
    }
    if runtime::waydroid_profile::experimental() {
        return verified_pc_store(enable_windows);
    }
    match runtime::open_store(enable_windows, false)? {
        runtime::PlayOpen::LauncherOnly => Ok(
            "Запрос передан Waydroid. Подпись магазина не проверена. В магазине найдите Brawl Stars только если доверяете его источнику.",
        ),
        checked => linked_store_message(checked),
    }
}

#[cfg(target_os = "linux")]
pub fn linked_store_message(opened: runtime::PlayOpen) -> Result<&'static str, String> {
    match opened {
        runtime::PlayOpen::SignIn => {
            Ok("Google Play открыл экран входа. Доступность Brawl Stars пока неизвестна.")
        }
        runtime::PlayOpen::Listing => {
            Ok("Запрос на открытие карточки Brawl Stars передан Google Play.")
        }
        runtime::PlayOpen::Store => {
            Ok("Запрос на открытие Google Play передан. В магазине найдите Brawl Stars.")
        }
        runtime::PlayOpen::LauncherOnly => {
            Err("Не удалось подтвердить подпись Google Play.".into())
        }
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
    fn on_device_checks_do_not_claim_verified_installs_or_offer_adb() {
        use runtime::EntryInventory::*;
        for inventory in [Sleeping, GameListed, GameMissing, NeedsWindows] {
            let status = entry_status(inventory);
            assert!(status.store == Store::AndroidChecks(inventory));
            assert_eq!(
                status.launch_label.is_some(),
                matches!(inventory, Sleeping | GameListed)
            );
            assert!(!status.game.contains("подтверждены"));
        }
    }

    #[test]
    fn a_temporary_connection_never_offers_an_unverified_or_restarted_session() {
        let running = |store, windows| Availability::Running {
            store,
            game: GameState::Play,
            windows,
        };
        for state in [
            Availability::Uninitialized,
            Availability::Stopped,
            running(PlayState::LauncherOnly, true),
            running(PlayState::Missing, true),
            running(PlayState::Signed, false),
        ] {
            assert!(linked_status(state).is_err());
        }
        let checked = linked_status(running(PlayState::Signed, true)).unwrap();
        assert!(checked.store == Store::Open && checked.launch_label.is_some());
        let paused = linked_status(Availability::Frozen).unwrap();
        assert!(paused.store == Store::CheckOnOpen && paused.launch_label.is_some());
        assert!(linked_store_message(runtime::PlayOpen::LauncherOnly).is_err());
        assert!(linked_store_message(runtime::PlayOpen::NeedsWindows).is_err());
    }

    #[test]
    fn only_offer_a_new_connection_when_the_store_is_unverified() {
        for (store, signed) in [(PlayState::Signed, true), (PlayState::LauncherOnly, false)] {
            let status = waydroid_status(Availability::Running {
                store,
                game: GameState::Missing,
                windows: false,
            });
            assert!(status.store == Store::EnableWindows { signed });
        }
    }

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
    fn only_a_launcher_candidate_with_ready_windows_offers_a_temporary_game_check() {
        let candidate = |game, windows| {
            waydroid_status(Availability::Running {
                store: PlayState::LauncherOnly,
                game,
                windows,
            })
            .launch_label
        };
        assert_eq!(
            candidate(GameState::Unverified, true),
            Some("Проверить и запустить")
        );
        assert_eq!(candidate(GameState::Unverified, false), None);
        assert_eq!(candidate(GameState::Missing, true), None);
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
