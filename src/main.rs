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
tapshift doctor            Проверить состояние Android-среды
tapshift pc start          Загрузить Android в подготовленном Waydroid
tapshift probe             Запустить системное приложение в подготовленном Waydroid
tapshift phone prepare     Подготовить инструменты Android по USB
tapshift phone doctor      Проверить Android по USB
tapshift --version         Версия программы
tapshift --help            Справка";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [] => app::run(),
        [arg] if arg == "launch" => desktop::launch().map(|()| desktop::launch_message().into()),
        [arg] if arg == "store" => {
            desktop::local_store().map(|()| "Запрос открытия магазина передан системе.".into())
        }
        [arg] if arg == "doctor" => Ok(runtime::report()),
        [pc, action] if pc == "pc" && action == "start" => runtime::start_pc(),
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
