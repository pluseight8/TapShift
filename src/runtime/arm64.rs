//! An isolated Android 17 profile using the upstream Guesthouse VM tools.
use super::{command::clean_command, lifecycle};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// Published in Guesthouse's shared/catalog/src/android.rs. The system disk comes from RUXN.
const IMAGE: &str = "guesthouse-android-17-2026-11-23.qcow2";
const IMAGE_HASH: &str = "d547bda57a11624e201bd6c4ea50f3e8da3f63997d5a2ffb575220050ec10917";
const IMAGE_SIZE: u64 = 1_375_578_112;

pub fn dispatch(action: &OsStr, archived: Option<&str>) -> Result<String, String> {
    if env::consts::ARCH != "x86_64" {
        return Err("Этот профиль Android 17 предназначен для Linux x86-64 с KVM.".into());
    }
    let host_runtime = lifecycle::runtime_dir()?;
    let _lock = lifecycle::lock_file(
        &host_runtime.join("tapshift-arm64.lock"),
        Instant::now() + Duration::from_secs(2),
    )?;
    let root = data_root()?;
    let profile = read_profile(&root)?;
    match (action.to_str(), profile) {
        (Some("prepare"), None) => prepare(&root, &host_runtime),
        (Some("prepare"), Some(_)) => {
            Ok("Профиль готов. Запуск через tapshift pc arm64 start.".into())
        }
        (Some("status"), None) => Ok("Профиль Android 17 не подготовлен.".into()),
        (Some("start"), Some(profile)) => {
            lifecycle::require_wayland()?;
            vm(&profile, &host_runtime, &["start", &machine_id(&profile)])?;
            open_screen(&profile, &host_runtime)?;
            Ok("Guesthouse запустил профиль Android 17. Запрос на открытие окна передан.".into())
        }
        (Some("status"), Some(profile)) => {
            vm(&profile, &host_runtime, &["status", &machine_id(&profile)])
        }
        (Some("stop"), Some(profile)) => {
            vm(&profile, &host_runtime, &["stop", &machine_id(&profile)])
        }
        (Some("rollback"), Some(profile)) => {
            vm(&profile, &host_runtime, &["stop", &machine_id(&profile)])?;
            fs::remove_file(root.join("active")).map_err(storage_error)?;
            Ok(format!(
                "Профиль отключён. Диски и настройки сохранены в {}.",
                profile.display()
            ))
        }
        (Some("stop" | "rollback"), None) => Ok("Активного профиля Android 17 нет.".into()),
        (Some("restore"), None) => {
            let name = archived
                .filter(|name| valid_profile_name(name))
                .ok_or("Укажите имя сохранённого каталога profile-XXXXXX.")?;
            let profile = root.join(name);
            if !profile.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err("Сохранённый профиль Android 17 не найден.".into());
            }
            vm(&profile, &host_runtime, &["status", &machine_id(&profile)])?;
            activate(&root, &profile)?;
            Ok(format!("Профиль {name} восстановлен."))
        }
        (Some("restore"), Some(_)) => {
            Err("Отключите текущий профиль командой tapshift pc arm64 rollback.".into())
        }
        (Some("start"), None) => {
            Err("Подготовьте профиль командой tapshift pc arm64 prepare.".into())
        }
        _ => Err("Действия ARM64-среды: prepare, start, status, stop, rollback, restore.".into()),
    }
}

fn data_root() -> Result<PathBuf, String> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
        .map(|path| path.join("TapShift/arm64"))
        .ok_or_else(|| "Каталог данных текущего пользователя недоступен.".into())
}

fn storage_error(error: io::Error) -> String {
    format!("Не удалось работать с файлами Android 17. {error}")
}

fn valid_profile_name(name: &str) -> bool {
    name.strip_prefix("profile-")
        .is_some_and(|id| id.len() == 6 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn machine_id(profile: &Path) -> String {
    let name = profile.file_name().expect("profile directory name");
    format!("tapshift-{}", name.to_string_lossy().to_ascii_lowercase())
}

fn read_profile(root: &Path) -> Result<Option<PathBuf>, String> {
    let name = match fs::read_to_string(root.join("active")) {
        Ok(name) => name,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage_error(error)),
    };
    let name = name.trim();
    let path = root.join(name);
    if valid_profile_name(name) && path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        Ok(Some(path))
    } else {
        Err("Указатель активного профиля Android 17 повреждён.".into())
    }
}

fn verified_image(path: &Path) -> io::Result<bool> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() != IMAGE_SIZE {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let size = io::copy(&mut File::open(path)?.take(IMAGE_SIZE + 1), &mut hash)?;
    Ok(size == IMAGE_SIZE && format!("{:x}", hash.finalize()) == IMAGE_HASH)
}

fn get_image(root: &Path) -> Result<PathBuf, String> {
    let destination = root.join(IMAGE);
    if verified_image(&destination).unwrap_or(false) {
        return Ok(destination);
    }
    let image = tempfile::NamedTempFile::new_in(root).map_err(storage_error)?;
    let result = clean_command("curl")
        .args([
            "--disable",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--retry",
            "2",
            "--retry-max-time",
            "600",
            "--max-time",
            "580",
            "--max-filesize",
            &IMAGE_SIZE.to_string(),
            "--output",
        ])
        .arg(image.path())
        .arg(format!("https://files.ruxn.com/p/guesthouse/{IMAGE}"))
        .status()
        .map_err(|error| format!("Не удалось запустить curl: {error}"))?;
    if !result.success() || !verified_image(image.path()).map_err(storage_error)? {
        return Err("Образ Android 17 не загрузился или не прошёл проверку SHA-256.".into());
    }
    image.as_file().sync_all().map_err(storage_error)?;
    image
        .persist(&destination)
        .map_err(|error| storage_error(error.error))?;
    Ok(destination)
}

fn prepare(root: &Path, host_runtime: &Path) -> Result<String, String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .map_err(storage_error)?;
    let profile = tempfile::Builder::new()
        .prefix("profile-")
        .tempdir_in(root)
        .map_err(storage_error)?;
    let path = profile.path();
    let machine = machine_id(path);
    // Fail on a missing VM client before downloading the 1.3 GiB system image.
    vm(path, host_runtime, &["list"])?;
    let image = get_image(root)?;
    let image = image
        .to_str()
        .ok_or("Guesthouse требует путь к образу в UTF-8.")?;
    vm(
        path,
        host_runtime,
        &[
            "new", &machine, "--kind", "android", "--iso", image, "--play", "off", "--disk", "16",
            "--cores", "4", "--ram", "4",
        ],
    )?;
    vm(path, host_runtime, &["set", &machine, "network", "none"])?;
    activate(root, path)?;
    let _ = profile.keep();
    Ok("Профиль готов. Запуск через tapshift pc arm64 start.".into())
}

fn activate(root: &Path, path: &Path) -> Result<(), String> {
    // Guesthouse stores absolute paths. Publish a pointer without moving the prepared profile.
    let mut active = tempfile::NamedTempFile::new_in(root).map_err(storage_error)?;
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|name| valid_profile_name(name))
        .ok_or("Не удалось определить имя профиля Android 17.")?;
    writeln!(active, "{name}").map_err(storage_error)?;
    active.as_file().sync_all().map_err(storage_error)?;
    active
        .persist(root.join("active"))
        .map_err(|error| storage_error(error.error))?;
    Ok(())
}

fn environment(command: &mut Command, profile: &Path, host_runtime: &Path) -> Result<(), String> {
    // Separate Guesthouse runtime sockets even from the user's own Guesthouse machines.
    let runtime = host_runtime
        .join("ts-arm64")
        .join(profile.file_name().expect("profile directory name"));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)
        .map_err(storage_error)?;
    let metadata = runtime.symlink_metadata().map_err(storage_error)?;
    if !metadata.is_dir()
        || metadata.uid() != lifecycle::uid()?
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err("Не удалось подтвердить выделенный каталог сессии Android 17.".into());
    }
    let display = env::var_os("WAYLAND_DISPLAY")
        .filter(|display| !display.is_empty())
        .unwrap_or_else(|| "wayland-0".into());
    command
        .env_remove("GUESTHOUSE_STORE")
        .env_remove("GUESTHOUSE_MACHINES")
        .env_remove("GUESTHOUSE_PROGRAM")
        .env_remove("GUESTHOUSE_SLOT")
        .env_remove("RUN_DIR")
        .env_remove("QEMU")
        .env("GUESTHOUSE_SHARED_MEMORY", &runtime)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", host_runtime.join(display))
        .env("PIPEWIRE_RUNTIME_DIR", host_runtime)
        .env("XDG_DATA_HOME", profile.join("data"))
        .env("XDG_CONFIG_HOME", profile.join("config"))
        .env("XDG_CACHE_HOME", profile.join("cache"))
        .env("XDG_STATE_HOME", profile.join("state"));
    Ok(())
}

fn vm(profile: &Path, host_runtime: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = clean_command("timeout");
    command.args(["180s", "guesthouse-vm"]).args(args);
    environment(&mut command, profile, host_runtime)?;
    let output = command
        .output()
        .map_err(|error| format!("Не удалось вызвать Guesthouse: {error}"))?;
    if output.status.code() == Some(127) {
        return Err("Установите Guesthouse для Linux вместе с qemu-img. Команда guesthouse-vm должна быть доступна в PATH.".into());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        Ok(stdout.trim().to_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "Guesthouse завершился с кодом {}. {} {}",
            output.status,
            stdout.trim(),
            stderr.trim()
        ))
    }
}

fn open_screen(profile: &Path, host_runtime: &Path) -> Result<(), String> {
    let system = Path::new("/usr/libexec/guesthouse/guesthouse-screen");
    let program = if system.is_file() {
        system
    } else {
        Path::new("guesthouse-screen")
    };
    let mut command = clean_command(program.to_str().expect("fixed program path"));
    command.arg(machine_id(profile)).stdout(Stdio::null());
    environment(&mut command, profile, host_runtime)?;
    match command.spawn() {
        Ok(mut child) => {
            std::thread::sleep(Duration::from_millis(150));
            if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "Android 17 запущен. Программа просмотра завершилась с кодом {status}."
                    ))
                };
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(error) => Err(format!(
            "Виртуальная машина запущена. Не удалось открыть окно Guesthouse: {error}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_profile_pointer_cannot_select_an_external_directory() {
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join("active");
        assert_eq!(read_profile(root.path()).unwrap(), None);
        fs::write(&active, "../profile-abc123\n").unwrap();
        assert!(read_profile(root.path()).is_err());
        let profile = root.path().join("profile-abc123");
        std::os::unix::fs::symlink(root.path(), &profile).unwrap();
        fs::write(&active, "profile-abc123\n").unwrap();
        assert!(read_profile(root.path()).is_err());
        fs::remove_file(&profile).unwrap();
        fs::create_dir(&profile).unwrap();
        assert_eq!(read_profile(root.path()).unwrap(), Some(profile));
    }
}
