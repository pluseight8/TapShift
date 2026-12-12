#![cfg_attr(
    all(windows, feature = "windows-gui", not(test)),
    windows_subsystem = "windows"
)]

mod app;
mod controls;
mod desktop;
mod game;
mod official;
mod phone;
mod runtime;
mod settings;
mod theme;

use std::process::ExitCode;

const HELP: &str = "\
TapShift — Same game. New platform.

tapshift                   Открыть окно TapShift
tapshift launch            Запросить запуск установленной Brawl Stars
tapshift store             Открыть Google Play для этой платформы
tapshift store --verify    Проверить подпись и открыть Brawl Stars в Google Play через Waydroid
tapshift store --enable-windows  Применить настройки окна Waydroid и открыть Google Play
tapshift doctor            Проверить состояние Android-среды
tapshift pc start          Загрузить Android в подготовленном Waydroid
tapshift pc setup          Подготовить Android с Google Apps через Waydroid
tapshift pc check-arm64    Выполнить ARM64-пробу в активной сессии Waydroid
tapshift pc arm64 prepare-waydroid IMAGES LAYER OUTPUT  Собрать отдельный каталог Waydroid 13 без изменения системы
tapshift pc arm64 prepare  Подготовить отдельный профиль Android 17
tapshift pc arm64 prepare-image IMAGE SHA256  Проверить и подготовить локальный образ Guesthouse
tapshift pc arm64 prepare-verified-image IMAGE SHA256 VARS SHA256  Импортировать образ с Secure Boot и Android Verified Boot
tapshift pc arm64 start    Запустить Android 17 и открыть его окно
tapshift pc arm64 start --touch  Использовать левую кнопку мыши как касание Android
tapshift pc arm64 start --headless  Дождаться загрузки Android 17 без окна
tapshift pc arm64 status   Состояние отдельного профиля Android 17
tapshift pc arm64 network  Показать настройку сети Android 17
tapshift pc arm64 network on|off  Настроить исходящую сеть остановленного профиля
tapshift pc arm64 stop     Остановить отдельный профиль Android 17
tapshift pc arm64 stop PROFILE  Остановить указанный профиль Android 17
tapshift pc arm64 update   Проверить версию образа и подготовить обновление
tapshift pc arm64 repair   Подготовить чистый профиль, сохранив прежние диски
tapshift pc arm64 profiles Показать сохранённые профили Android 17
tapshift pc arm64 rollback Остановить профиль и убрать его из TapShift, сохранив данные
tapshift pc arm64 restore PROFILE  Вернуть сохранённый профиль Android 17
tapshift probe             Запустить системное приложение в подготовленном Waydroid
tapshift phone prepare     Подготовить инструменты Android по USB
tapshift phone doctor      Проверить Android по USB
tapshift --version         Версия программы
tapshift --help            Справка";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => app::run(),
        #[cfg(target_os = "linux")]
        [arg] if arg == "--waydroid-adb-worker" => runtime::serve_adb().map(|()| String::new()),
        [arg] if arg == "launch" => desktop::launch().map(|()| desktop::launch_message().into()),
        [arg] if arg == "store" => desktop::local_store().map(str::to_owned),
        #[cfg(target_os = "linux")]
        [store, flag] if store == "store" && flag == "--verify" => {
            // A CLI invocation owns its temporary connection only until the
            // foreground activity has been confirmed. Never open unverified Play.
            let request = runtime::Verification::with_prompt(|fingerprint| {
                eprintln!(
                    "Отпечаток ADB для этой проверки\n{fingerprint}\nРазрешите отладку только при совпадении. Оставьте «Всегда разрешать» выключенным."
                );
            });
            runtime::connect_play(false, &request)
                .and_then(|(_, opened)| desktop::linked_store_message(opened))
                .map(str::to_owned)
        }
        #[cfg(target_os = "linux")]
        [store, flag] if store == "store" && flag == "--enable-windows" => {
            desktop::setup_play_windows().map(str::to_owned)
        }
        [arg] if arg == "doctor" => Ok(runtime::report()),
        [pc, action] if pc == "pc" && action == "start" => runtime::start_pc(),
        #[cfg(target_os = "linux")]
        [pc, action] if pc == "pc" && action == "setup" => desktop::prepare_pc().map(str::to_owned),
        #[cfg(target_os = "linux")]
        [pc, action] if pc == "pc" && action == "check-arm64" => runtime::check_arm64(),
        #[cfg(target_os = "linux")]
        [pc, arm64, action, images, layer, output]
            if pc == "pc" && arm64 == "arm64" && action == "prepare-waydroid" =>
        {
            runtime::waydroid_profile::prepare(images.as_ref(), layer.as_ref(), output.as_ref())
        }
        #[cfg(target_os = "linux")]
        [pc, arm64, action, image, sha256]
            if pc == "pc" && arm64 == "arm64" && action == "prepare-image" =>
        {
            runtime::arm64::prepare_image(std::path::Path::new(image), sha256)
        }
        #[cfg(target_os = "linux")]
        [pc, arm64, action, image, image_hash, vars, vars_hash]
            if pc == "pc" && arm64 == "arm64" && action == "prepare-verified-image" =>
        {
            runtime::arm64::prepare_verified_image(
                std::path::Path::new(image),
                image_hash,
                std::path::Path::new(vars),
                vars_hash,
            )
        }
        #[cfg(target_os = "linux")]
        [pc, arm64, action] if pc == "pc" && arm64 == "arm64" => {
            runtime::arm64::dispatch(action, None)
        }
        #[cfg(target_os = "linux")]
        [pc, arm64, action, detail]
            if pc == "pc"
                && arm64 == "arm64"
                && (action == "restore"
                    || action == "stop"
                    || (action == "network" && (detail == "on" || detail == "off"))
                    || (action == "start" && (detail == "--headless" || detail == "--touch"))) =>
        {
            detail
                .to_str()
                .ok_or_else(|| "Ожидался идентификатор профиля или параметр в UTF-8.".to_owned())
                .and_then(|detail| runtime::arm64::dispatch(action, Some(detail)))
        }
        [arg] if arg == "probe" => runtime::run_probe(),
        [phone, action] if phone == "phone" && action == "prepare" => {
            phone::prepare().map(|()| "Инструменты Android по USB готовы.".into())
        }
        [phone, action] if phone == "phone" && action == "doctor" => {
            desktop::Target::Phone.inspect().map(|status| status.game)
        }
        [arg] if arg == "--help" || arg == "-h" => Ok(HELP.to_string()),
        [arg] if arg == "--version" || arg == "-V" => {
            Ok(format!("TapShift {}", env!("CARGO_PKG_VERSION")))
        }
        _ => {
            eprintln!("{HELP}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(message) => {
            if !message.is_empty() {
                println!("{message}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("TapShift: {message}");
            ExitCode::FAILURE
        }
    }
}
