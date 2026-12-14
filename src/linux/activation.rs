use super::{registration::Identity, service::Service};
use crate::Destination;
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{
        Pid, PidfdFlags, Signal, getpid, getppid, getuid, pidfd_open,
        set_parent_process_death_signal,
    },
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Read,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn display() -> Result<(PathBuf, String)> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("Нужен сеанс Wayland.")?);
    let uid = getuid().as_raw();
    ensure!(
        runtime == Path::new(&format!("/run/user/{uid}")),
        "Нужен локальный сеанс Wayland."
    );
    let meta = fs::symlink_metadata(&runtime)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "Неверные права XDG_RUNTIME_DIR."
    );
    let screen = env::var("WAYLAND_DISPLAY").context("Войдите в сеанс Wayland.")?;
    let name = Path::new(&screen)
        .strip_prefix(&runtime)
        .unwrap_or(Path::new(&screen));
    let name = name.to_str().context("Не удалось определить дисплей.")?;
    ensure!(
        !name.is_empty()
            && name.len() < 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "Нужен локальный дисплей Wayland."
    );
    let meta = fs::symlink_metadata(runtime.join(name)).context("Дисплей Wayland отключён.")?;
    ensure!(
        meta.file_type().is_socket() && meta.uid() == uid,
        "Не удалось проверить дисплей Wayland."
    );
    Ok((runtime, name.into()))
}

// Both helpers are short-lived. Their stdout is a single bounded receipt and
// stderr never enters crash reports, the UI, or a log with package names.
pub(super) fn receipt(cmd: &mut Command, seconds: u64) -> Result<String> {
    let parent = getpid();
    // The distribution binding may block waiting for Binder for many
    // minutes. A dead launcher cannot enforce the normal pidfd timeout.
    // SAFETY: between fork and exec this uses only prctl/getppid syscalls
    // and allocation-free conversion of a static error kind or OS errno.
    unsafe {
        cmd.pre_exec(move || {
            set_parent_process_death_signal(Some(Signal::KILL))?;
            if getppid() != Some(parent) {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir("/")
        .spawn()
        .context("Не удалось запустить системный компонент.")?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let result = (|| -> Result<String> {
        let id = Pid::from_raw(child.id() as i32).context("Неверный номер процесса.")?;
        let fd = pidfd_open(id, PidfdFlags::empty())?;
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        loop {
            let time = Timespec::try_from(deadline.saturating_duration_since(Instant::now()))?;
            match poll(&mut fds, Some(&time)) {
                Err(rustix::io::Errno::INTR) => continue,
                Ok(0) => bail!("Android не ответил вовремя. Повторите запуск."),
                Ok(_) => break,
                Err(err) => return Err(err.into()),
            }
        }
        ensure!(
            child.wait()?.success(),
            "Системный компонент завершился с ошибкой."
        );
        let mut output = String::new();
        if let Some(pipe) = child.stdout.take() {
            rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK)?;
            pipe.take(128).read_to_string(&mut output)?;
        }
        ensure!(
            output.len() < 128,
            "Некорректный ответ системного компонента."
        );
        Ok(output)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(super) fn session_binary(exe: PathBuf, digest: Option<&str>) -> Result<PathBuf> {
    // A one-file developer build can serve its own session. The packaged
    // build pins a second, smaller binary compiled without the desktop.
    let Some(hash) = digest else { return Ok(exe) };
    const BAD: &str =
        "Файл службы TapShift не совпадает с версией приложения. Переустановите сборку целиком.";
    ensure!(
        hash.len() == 64 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
        BAD
    );
    let bin = exe.with_file_name(format!("tapshift-session-{}", &hash[..16]));
    let meta = bin.symlink_metadata().context(BAD)?;
    ensure!(
        meta.is_file()
            && meta.len() <= 64 * 1024 * 1024
            && (meta.uid() == getuid().as_raw() || meta.uid() == 0)
            && meta.mode() & 0o6022 == 0
            && meta.mode() & 0o100 != 0,
        BAD
    );
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(&bin).context(BAD)?, &mut sha)?;
    ensure!(format!("{:x}", sha.finalize()) == hash, BAD);
    Ok(bin)
}

pub(super) fn begin(identity: &Identity, runtime: &Path, screen: &str) -> Result<()> {
    let profile = identity.selected()?;
    let binary = session_binary(env::current_exe()?, option_env!("TAPSHIFT_SESSION_SHA256"))?;
    // Let the service manager remove the sockets after *all* processes
    // exit, even if the relay is killed or the desktop logs out.
    let name = match profile.panel {
        super::registration::Panel::Relay(name) => {
            ensure!(
                screen == "wayland-0"
                    && fs::symlink_metadata(runtime.join(&name))
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                "Сеанс сенсорного ввода ещё занят. Повторите запуск."
            );
            name
        }
        _ => {
            let dir = super::relay::temporary_directory(runtime)?;
            let name = dir
                .path()
                .file_name()
                .and_then(|part| part.to_str())
                .context("Нет имени каталога Wayland.")?
                .to_owned();
            dir.close()?;
            name
        }
    };
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    receipt(
        Command::new("/usr/bin/systemd-run")
            .args([
                "--user",
                "--quiet",
                "--collect",
                "--service-type=exec",
                "--unit=tapshift-play-session",
                "--expand-environment=no",
                "--property=RuntimeDirectoryMode=0700",
            ])
            .arg(format!("--property=RuntimeDirectory={name}"))
            .arg(format!(
                "--setenv=XDG_DATA_HOME={}",
                identity.home.display()
            ))
            .arg(format!("--setenv=XDG_RUNTIME_DIR={}", runtime.display()))
            .arg(format!("--setenv=WAYLAND_DISPLAY={screen}"))
            .arg(format!("--setenv=XDG_CURRENT_DESKTOP={desktop}"))
            .arg("--")
            .arg(binary)
            .arg("--waydroid-session"),
        12,
    )
    .context("Служба сеанса TapShift не запустилась.")?;
    Ok(())
}

fn call_platform(
    service: &Service,
    identity: &Identity,
    pid: u32,
    destination: Option<Destination>,
) -> Result<String> {
    identity.check()?;
    let entry = destination.map_or_else(|| "query".into(), |target| identity.entry(target));
    receipt(
        Command::new("/usr/bin/python3")
            // Hold the write end until the dispatch finishes. If the
            // launcher exits while booting, the receiver observes EOF.
            .stdin(Stdio::piped())
            .args(["-I", "-B", "-c", include_str!("dispatch.py")])
            .arg(&service.name)
            .arg(pid.to_string())
            .arg(entry)
            .env("XDG_DATA_HOME", &identity.home),
        if destination.is_some() { 85 } else { 3 },
    )
}

pub(super) fn dispatch(
    service: &Service,
    identity: &Identity,
    pid: u32,
    destination: Destination,
) -> Result<()> {
    interpret(&call_platform(service, identity, pid, Some(destination))?)
}

pub(super) fn presence(service: &Service, identity: &Identity, pid: u32) -> Option<bool> {
    let receipt = call_platform(service, identity, pid, None).ok()?;
    identity.check().ok()?;
    match receipt.as_str() {
        "found\n" => Some(true),
        "absent\n" => Some(false),
        _ => None,
    }
}

#[derive(Debug)]
pub struct GameMissing;

impl std::fmt::Display for GameMissing {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Brawl Stars не установлена. Проверьте доступность игры в Google Play.")
    }
}

impl std::error::Error for GameMissing {}

fn interpret(answer: &str) -> Result<()> {
    match answer {
        "sent\n" => Ok(()),
        "absent\n" => Err(GameMissing.into()),
        "store\n" => bail!("В этом профиле нет доступного приложения Google Play."),
        "entry\n" => bail!(
            "Android не нашёл системный компонент запуска TapShift. Проверьте версию профиля."
        ),
        "bridge\n" => {
            bail!("Android не загрузил конфигурацию ARM64. Проверьте версию системного слоя.")
        }
        "timeout\n" => bail!("Android ещё загружается. Повторите запуск через минуту."),
        "changed\n" => bail!("Во время запуска сменился сеанс Android."),
        "window\n" => {
            bail!("Для GNOME требуется профиль с одним окном. Проверьте настройки Waydroid.")
        }
        "binder\n" => bail!("Служба приложений Waydroid не приняла запрос."),
        "service\n" => bail!("Waydroid не смог проверить текущий сеанс или открыть приложение."),
        _ => bail!("Не удалось подтвердить передачу запроса Android."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packaged_worker_does_not_fall_back_to_another_build() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let gui = root.path().join("tapshift");
        let body = b"one-build";
        let hash = format!("{:x}", Sha256::digest(body));
        let file = root
            .path()
            .join(format!("tapshift-session-{}", &hash[..16]));
        let resolve = || session_binary(gui.clone(), Some(&hash));
        assert_eq!(session_binary(gui.clone(), None).unwrap(), gui);
        assert!(resolve().is_err());
        fs::write(&file, body).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(resolve().unwrap(), file);
        fs::write(&file, b"another build").unwrap();
        assert!(resolve().is_err());
        fs::rename(&file, &gui).unwrap();
        fs::write(&gui, body).unwrap();
        symlink(&gui, &file).unwrap();
        assert!(resolve().is_err());
    }

    #[test]
    fn only_a_complete_receipt_means_dispatch() {
        assert!(interpret("sent\n").is_ok());
        assert!(interpret("absent\n").unwrap_err().is::<GameMissing>());
        assert!(!interpret("store\n").unwrap_err().is::<GameMissing>());
        for text in [
            "",
            "absent\n",
            "sent",
            "sent\nsent\n",
            "service\n",
            "sent \n",
            "ok\n",
        ] {
            assert!(interpret(text).is_err());
        }
    }

    #[test]
    fn helper_exit_status_and_bounds_matter() {
        assert!(receipt(&mut Command::new("/usr/bin/false"), 1).is_err());
        assert!(receipt(Command::new("/usr/bin/printf").arg("a".repeat(128)), 1).is_err());
        assert_eq!(
            receipt(Command::new("/usr/bin/printf").arg("sent\n"), 1).unwrap(),
            "sent\n"
        );
        assert!(receipt(Command::new("/usr/bin/sleep").arg("10"), 0).is_err());
    }
}
