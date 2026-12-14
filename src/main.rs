#![cfg_attr(
    all(windows, not(test), feature = "desktop"),
    windows_subsystem = "windows"
)]

use anyhow::Result;
#[cfg(not(windows))]
use anyhow::bail;
#[cfg(any(windows, test))]
mod play_link;
#[cfg(windows)]
mod windows_pc;

#[cfg(target_os = "linux")]
mod controls;
#[cfg(all(target_os = "linux", feature = "desktop"))]
mod desktop;
#[cfg(target_os = "linux")]
mod linux;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Play,
    Game,
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let words = words.as_slice();
    #[cfg(target_os = "linux")]
    let (source, words) = match words {
        ["--temporary-profile", session, signer, digest, rest @ ..]
            if matches!(
                rest,
                [] | ["store" | "launch" | "status" | "stop" | "install"]
                    | ["install", "--replace"]
            ) =>
        {
            (linux::Source::temporary(session, signer, digest)?, rest)
        }
        _ => (linux::Source::default(), words),
    };
    match words {
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        [] => desktop::run(source)?,
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        ["install"] | ["install", "--replace"] => {
            println!("{}", linux::install::install(&source, words.len() == 2)?);
        }
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        ["rollback"] => println!("{}", linux::install::rollback()?),
        ["--version"] => println!("TapShift {}", env!("CARGO_PKG_VERSION")),
        #[cfg(target_os = "linux")]
        ["pc", "arm64", "prepare-waydroid", images, layer, target] => {
            linux::stage(images, layer, target)?
        }
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        ["--help"] => println!(
            "TapShift [store | launch | status | stop | install [--replace] | rollback | --version]"
        ),
        #[cfg(all(not(windows), not(all(target_os = "linux", feature = "desktop"))))]
        ["--help"] => println!("TapShift [store | launch | status | stop | --version]"),
        #[cfg(windows)]
        ["--help"] => println!("TapShift [store | launch | status | --version]"),
        #[cfg(target_os = "linux")]
        ["stop"] => println!("{}", linux::stop(&source)?),
        #[cfg(target_os = "linux")]
        ["status"] => println!("{}", linux::status(&source)?),
        #[cfg(target_os = "linux")]
        [cmd @ ("store" | "launch")] => {
            let target = if *cmd == "store" {
                Destination::Play
            } else {
                Destination::Game
            };
            println!(
                "{}",
                linux::open(&source, target, linux::Start::Keep, |status| eprintln!(
                    "{status}"
                ))?
            );
        }
        #[cfg(target_os = "linux")]
        ["--waydroid-session"] => linux::session()?,
        #[cfg(target_os = "linux")]
        ["--waydroid-input-worker"] => linux::input_worker()?,
        #[cfg(windows)]
        _ => {
            if let Err(error) = windows_pc::run(words) {
                if words.is_empty() {
                    windows_pc::alert(&error);
                }
                return Err(error);
            }
        }
        #[cfg(not(windows))]
        _ => bail!("Используйте tapshift --help."),
    }
    Ok(())
}
