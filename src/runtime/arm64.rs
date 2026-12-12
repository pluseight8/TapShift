//! An isolated Android 17 profile using the upstream Guesthouse VM tools.
mod bootstrap;
mod download;
mod image;
mod qemu;
mod secure;

use super::{command::clean_command, lifecycle};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// Published in Guesthouse's shared/catalog/src/android.rs. The system disk comes from RUXN.
const IMAGE: &str = "guesthouse-android-17-2026-11-23.qcow2";
const IMAGE_HASH: &str = "d547bda57a11624e201bd6c4ea50f3e8da3f63997d5a2ffb575220050ec10917";
const IMAGE_SIZE: u64 = 1_375_578_112;
const IMAGE_CHUNK_BYTES: u64 = 32 * 1024 * 1024;
const BOOT_TIMEOUT: Duration = Duration::from_secs(180);
const VM_TIMEOUT: Duration = Duration::from_secs(180);
const SHUTDOWN_BOOT_GRACE: Duration = Duration::from_secs(105);
// Guesthouse can take another 100 seconds to ask Android to shut down and
// 20 seconds to confirm the VM exited after falling back to SIGTERM.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(235);
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
const FORCED_SHUTDOWN: &str = "did not shut down in time, so the VM was turned off.";
const TOUCH_VIEWER_REQUIRED: &str = "Для сенсорного ввода нужен просмотрщик из AppImage TapShift.";
const IMPORT_STATE: &str = "image-import-state";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageImport {
    Pending,
    Verified,
    SecurePending,
    SecureVerified,
}

impl ImageImport {
    fn secure(self) -> bool {
        matches!(self, Self::SecurePending | Self::SecureVerified)
    }
}

enum ProfileImage<'a> {
    BuiltIn,
    Imported(&'a str),
    Secure(&'a str),
}

pub(crate) fn open_touch() -> Result<(), String> {
    lifecycle::require_wayland()?;
    if !packaged_screen_dir()?.is_some_and(|dir| dir.join("guesthouse-screen.sha256").is_file()) {
        return Err(TOUCH_VIEWER_REQUIRED.into());
    }
    if read_profile(&data_root()?)?.is_none() {
        crate::controls::android_input_settings()?;
        dispatch(OsStr::new("prepare"), None)?;
    }
    dispatch(OsStr::new("start"), Some("--touch")).map(|_| ())
}

pub fn dispatch(action: &OsStr, detail: Option<&str>) -> Result<String, String> {
    let action = action.to_str();
    let LockedProfiles {
        host_runtime,
        root,
        _lock,
        _data_lock,
    } = lock_profiles(matches!(action, Some("prepare" | "repair")))?;
    if action == Some("stop")
        && let Some(name) = detail
    {
        let profile = saved_profile(&root, name)?;
        return stop_profile(&profile, &host_runtime);
    }
    let profile = read_profile(&root);
    if action == Some("profiles") {
        return list_profiles(&root, profile.as_ref().ok().and_then(Option::as_deref));
    }
    let recovering = matches!(action, Some("restore" | "repair")) && profile.is_err();
    let profile = if recovering { None } else { profile? };
    match (action, profile) {
        (Some("prepare"), None) => prepare(&root, &host_runtime),
        (Some("prepare"), Some(profile)) => {
            inspect_disks(&profile)?;
            let secure = require_ready_image(&profile)?;
            let tools = Guesthouse::prepare(&root, &host_runtime)?;
            qemu::launcher_for_mode(&root, &tools.program, secure)?;
            if !running_qmp(&profile_runtime(&profile, &host_runtime))? {
                set_profile_disk_permissions(&profile)?;
            }
            Ok("Профиль готов. Запуск через tapshift pc arm64 start.".into())
        }
        (Some("update"), Some(profile)) => {
            let network = inspect_disks(&profile)?;
            require_built_in_image(&profile)?;
            match image_hash(&profile)?.as_str() {
                image::REVISION => Ok("Уже установлен образ из этой версии TapShift.".into()),
                IMAGE_HASH => update_legacy_profile(&root, &host_runtime, &profile, network),
                _ => Err("Для этой версии Android нет проверенного способа переноса данных. Активный профиль сохранён.".into()),
            }
        }
        (Some("update"), None) => Err("Подготовьте профиль командой tapshift pc arm64 prepare.".into()),
        (Some("repair"), profile) => {
            if let Some(profile) = &profile {
                require_built_in_image(profile)?;
            }
            replace_profile(&root, &host_runtime, profile.as_deref(), Network::Off)
        }
        (Some("status"), None) => Ok("Профиль Android 17 не подготовлен.".into()),
        (Some("network"), None) => Err("Подготовьте профиль командой tapshift pc arm64 prepare.".into()),
        (Some("network"), Some(profile)) => {
            let current = inspect_disks(&profile)?;
            let network = match detail {
                None => current,
                Some("on") => Network::Nat,
                Some("off") => Network::Off,
                _ => return Err("Настройка сети Android 17 принимает on или off.".into()),
            };
            if network != current {
                set_network(&profile, &host_runtime, network)?;
            }
            Ok(network.message().into())
        }
        (Some("start"), Some(profile)) => {
            inspect_disks(&profile)?;
            let secure = require_ready_image(&profile)?;
            let headless = detail == Some("--headless");
            let touch = detail == Some("--touch");
            let input = if touch {
                crate::controls::android_input_settings()?
            } else {
                None
            };
            if !headless {
                lifecycle::require_wayland()?;
            }
            let tools = Guesthouse::prepare(&root, &host_runtime)?;
            if touch && (tools.bin.is_none() || packaged_screen(&root)?.is_none()) {
                return Err(TOUCH_VIEWER_REQUIRED.into());
            }
            let machine = machine_id(&profile);
            let report = vm(&profile, &host_runtime, &["start", &machine])?;
            if (headless || secure)
                && let Err(error) = wait_for_boot(&profile, &host_runtime, BOOT_TIMEOUT)
            {
                // A second viewer must never stop an existing Android session.
                if secure && started_here(&report, &machine)
                    && let Err(stop_error) = vm(&profile, &host_runtime, &["stop", &machine])
                        .and_then(|report| shutdown_state(&report, &machine))
                {
                    return Err(format!("{error}\n{stop_error}"));
                }
                return Err(error);
            }
            if headless {
                return Ok("Android 17 загрузился в фоновом режиме.".into());
            }
            open_screen(&profile, &host_runtime, touch, input.as_ref())?;
            Ok("Guesthouse запустил профиль Android 17. Запрос на открытие окна передан.".into())
        }
        (Some("status"), Some(profile)) => {
            inspect_disks(&profile)?;
            let status = vm(&profile, &host_runtime, &["status", &machine_id(&profile)])?;
            match import_state(&profile) {
                Ok(Some(ImageImport::SecureVerified)) => Ok(format!(
                    "{status}\nИмпорт с Secure Boot и Android Verified Boot · SHA-256 диска {} · SHA-256 исходных OVMF VARS {}",
                    image_hash(&profile)?,
                    secure::seed_hash(&profile)?,
                )),
                Ok(Some(ImageImport::Verified)) => Ok(format!(
                    "{status}\nЛокальный образ Guesthouse · SHA-256 {}",
                    image_hash(&profile)?,
                )),
                Err(error) => Err(format!("{status}\n{error}")),
                _ => Ok(status),
            }
        }
        (Some("stop"), Some(profile)) => stop_profile(&profile, &host_runtime),
        (Some("rollback"), Some(profile)) => {
            let shutdown = stop_profile(&profile, &host_runtime)?;
            fs::remove_file(root.join("active")).map_err(storage_error)?;
            sync_directory(&root)?;
            Ok(format!(
                "{shutdown}\nПрофиль отключён. Диски и настройки сохранены в {}.",
                profile.display()
            ))
        }
        (Some("stop" | "rollback"), None) => Ok("Активного профиля Android 17 нет.".into()),
        (Some("restore"), None) => {
            let name = detail.ok_or("Укажите имя сохранённого каталога profile-XXXXXX.")?;
            let profile = saved_profile(&root, name)?;
            require_ready_image(&profile)?;
            inspect_disks(&profile)?;
            Guesthouse::prepare(&root, &host_runtime)?;
            activate_when_stopped(&root, &host_runtime, &profile)?;
            Ok(format!("Профиль {name} восстановлен."))
        }
        (Some("restore"), Some(_)) => {
            Err("Отключите текущий профиль командой tapshift pc arm64 rollback.".into())
        }
        (Some("start"), None) => {
            Err("Подготовьте профиль командой tapshift pc arm64 prepare.".into())
        }
        _ => Err("Действия ARM64-среды: prepare, prepare-image IMAGE SHA256, prepare-verified-image IMAGE SHA256 VARS SHA256, start, status, network, stop, update, repair, profiles, rollback, restore.".into()),
    }
}

struct LockedProfiles {
    root: PathBuf,
    host_runtime: PathBuf,
    _lock: File,
    _data_lock: Option<File>,
}

fn lock_profiles(create: bool) -> Result<LockedProfiles, String> {
    if env::consts::ARCH != "x86_64" {
        return Err("Этот профиль Android 17 предназначен для Linux x86-64 с KVM.".into());
    }
    let host_runtime = lifecycle::runtime_dir()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let _lock = lifecycle::lock_file(&host_runtime.join("tapshift-arm64.lock"), deadline)?;
    let root = data_root()?;
    let _data_lock = lock_data_root(&root, create, deadline)?;
    Ok(LockedProfiles {
        root,
        host_runtime,
        _lock,
        _data_lock,
    })
}

pub fn prepare_image(source: &Path, sha256: &OsStr) -> Result<String, String> {
    let sha256 = parse_sha256(sha256)?;
    let store = lock_profiles(true)?;
    prepare_pinned_profile(&store.root, &store.host_runtime, source, &sha256, None)
}

pub fn prepare_verified_image(
    source: &Path,
    image_hash: &OsStr,
    vars: &Path,
    vars_hash: &OsStr,
) -> Result<String, String> {
    let image_hash = parse_sha256(image_hash)?;
    let vars_hash = parse_sha256(vars_hash)?;
    let seed = secure::load_vars(vars, &vars_hash)?;
    secure::check_firmware()?;
    let store = lock_profiles(true)?;
    prepare_pinned_profile(
        &store.root,
        &store.host_runtime,
        source,
        &image_hash,
        Some((&seed, &vars_hash)),
    )
}

fn parse_sha256(sha256: &OsStr) -> Result<String, String> {
    Ok(sha256
        .to_str()
        .filter(|value| valid_image_hash(value))
        .ok_or("Укажите ожидаемую SHA-256 из 64 шестнадцатеричных цифр.")?
        .to_ascii_lowercase())
}

fn prepare_pinned_profile(
    root: &Path,
    host_runtime: &Path,
    source: &Path,
    sha256: &str,
    secure_seed: Option<(&[u8], &str)>,
) -> Result<String, String> {
    let previous = read_profile(root)?;
    check_stopped_profiles(host_runtime)?;
    let (_staging, disk) = image::stage_pinned(root, source, sha256)?;
    let tools = Guesthouse::prepare(root, host_runtime)?;
    tools.check_vm()?;
    tools.check_qemu_img()?;
    qemu::launcher_for_mode(root, &tools.program, secure_seed.is_some())?;
    image::ensure_standalone_qcow2(&disk, &tools.qemu_img())?;
    if let Some(previous) = &previous {
        require_stopped(previous, host_runtime)?;
    }
    let mode = if secure_seed.is_some() {
        ProfileImage::Secure(sha256)
    } else {
        ProfileImage::Imported(sha256)
    };
    let replacement = create_profile_with_disk(root, host_runtime, &disk, mode)?;
    if let Some((vars, hash)) = secure_seed {
        secure::install_vars(
            replacement.path(),
            &machine_folder(replacement.path()),
            vars,
            hash,
        )?;
    }
    activate_verified_profile(root, host_runtime, replacement, Network::Off, false)?;
    Ok(previous.map_or_else(
        || "Локальный образ прошёл загрузку и штатное выключение. Профиль активирован.".into(),
        |path| {
            format!(
                "Локальный образ активирован. Прежний профиль сохранён в {}.",
                path.display()
            )
        },
    ))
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

fn lock_data_root(root: &Path, create: bool, deadline: Instant) -> Result<Option<File>, String> {
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(storage_error)?;
    }
    let metadata = match root.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
        Err(error) => return Err(storage_error(error)),
    };
    if !metadata.is_dir() || metadata.uid() != lifecycle::uid()? || metadata.mode() & 0o022 != 0 {
        return Err(format!(
            "Небезопасный каталог данных Android. {}",
            root.display()
        ));
    }
    lifecycle::lock_file(&root.join(".tapshift-arm64.lock"), deadline).map(Some)
}

fn storage_error(error: io::Error) -> String {
    format!("Не удалось работать с файлами Android 17. {error}")
}

fn valid_profile_name(name: &str) -> bool {
    name.strip_prefix("profile-")
        .is_some_and(|id| id.len() == 6 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn saved_profile(root: &Path, name: &str) -> Result<PathBuf, String> {
    if !valid_profile_name(name) {
        return Err("Укажите имя сохранённого каталога profile-XXXXXX.".into());
    }
    let profile = root.join(name);
    if !profile
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err("Сохранённый профиль Android 17 не найден.".into());
    }
    Ok(profile)
}

fn machine_id(profile: &Path) -> String {
    let name = profile.file_name().expect("profile directory name");
    format!("tapshift-{}", name.to_string_lossy().to_ascii_lowercase())
}

fn read_profile(root: &Path) -> Result<Option<PathBuf>, String> {
    let name = match read_regular(&root.join("active"), 128) {
        Ok(name) => name,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage_error(error)),
    };
    let name = name.trim();
    let path = root.join(name);
    if valid_profile_name(name) && path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        Ok(Some(path))
    } else {
        Err("Указатель активного профиля Android 17 повреждён. Используйте tapshift pc arm64 profiles и restore PROFILE.".into())
    }
}

fn read_regular(path: &Path, max_bytes: u64) -> io::Result<String> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ожидался обычный файл допустимого размера",
        ));
    }
    let mut content = String::new();
    File::open(path)?
        .take(max_bytes + 1)
        .read_to_string(&mut content)?;
    if content.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "файл увеличился во время чтения",
        ));
    }
    Ok(content)
}

fn machine_folder(profile: &Path) -> PathBuf {
    profile
        .join("data/guesthouse/machines")
        .join(machine_id(profile))
}

fn set_profile_disk_permissions(profile: &Path) -> Result<(), String> {
    let uid = lifecycle::uid()?;
    let directory = machine_folder(profile);
    for name in ["disk.qcow2", "data.qcow2", "OVMF_VARS.fd"] {
        let path = directory.join(name);
        let entry = path.symlink_metadata().map_err(storage_error)?;
        let invalid = || format!("Ожидался отдельный файл профиля. {}", path.display());
        if !entry.is_file() || entry.uid() != uid || entry.nlink() != 1 {
            return Err(invalid());
        }
        let file = File::open(&path).map_err(storage_error)?;
        let metadata = file.metadata().map_err(storage_error)?;
        if (entry.dev(), entry.ino()) != (metadata.dev(), metadata.ino())
            || metadata.uid() != uid
            || metadata.nlink() != 1
        {
            return Err(invalid());
        }
        // Guesthouse may copy the read-only bits from the verified system image.
        if metadata.mode() & 0o7777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(storage_error)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Network {
    Off,
    Nat,
}

impl Network {
    fn setting(self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::Nat => "nat",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Off => "Доступ к внешней сети для Android 17 выключен.",
            Self::Nat => "Для Android 17 настроена исходящая сеть через NAT Guesthouse.",
        }
    }
}

fn inspect_disks(profile: &Path) -> Result<Network, String> {
    let directory = machine_folder(profile);
    let relative = directory
        .strip_prefix(profile)
        .expect("machine directory inside profile");
    let resolved = directory.canonicalize().map_err(|error| {
        format!(
            "Каталог машины профиля недоступен. {}. {error}",
            directory.display()
        )
    })?;
    if resolved
        != profile
            .canonicalize()
            .map_err(storage_error)?
            .join(relative)
    {
        return Err("Каталог машины ссылается за пределы ожидаемого расположения профиля.".into());
    }
    let file = directory.join("machine.json");
    let config = read_regular(&file, 128 * 1024).map_err(|error| {
        format!(
            "Не удалось прочитать конфигурацию Guesthouse. {}. {error}",
            file.display()
        )
    })?;
    let settings: serde_json::Value = serde_json::from_str(&config)
        .map_err(|error| format!("Некорректная конфигурация Guesthouse. {error}"))?;
    for (key, file) in [
        ("disk", "disk.qcow2"),
        ("android_data", "data.qcow2"),
        ("vars", "OVMF_VARS.fd"),
    ] {
        let expected = directory.join(file);
        let local = settings[key]
            .as_str()
            .is_some_and(|path| Path::new(path) == expected)
            && expected
                .symlink_metadata()
                .is_ok_and(|info| info.is_file() && info.len() > 0);
        if !local {
            return Err(format!(
                "Диск или файл прошивки профиля недоступен. {}",
                expected.display()
            ));
        }
        if file.ends_with(".qcow2") {
            let mut magic = [0; 4];
            if File::open(&expected)
                .and_then(|mut file| file.read_exact(&mut magic))
                .is_err()
                || &magic != b"QFI\xfb"
            {
                return Err(format!("Ожидался диск QCOW2. {}", expected.display()));
            }
        }
    }
    let restricted_settings = ["android_play", "start_without_jail", "passt"];
    if restricted_settings.iter().any(|key| {
        !matches!(
            settings.get(key),
            None | Some(serde_json::Value::Bool(false))
        )
    }) {
        return Err("TapShift ожидает профиль с изоляцией Guesthouse, без microG и passt.".into());
    }
    match settings["network_mode"].as_str() {
        Some("none") => Ok(Network::Off),
        Some("nat") if nat_settings(&settings) => Ok(Network::Nat),
        _ => Err("TapShift поддерживает отключённую сеть и исходящий NAT Guesthouse.".into()),
    }
}

fn nat_settings(settings: &serde_json::Value) -> bool {
    let forwards = match settings.get("forwards") {
        None => true,
        Some(value) => value.as_array().is_some_and(Vec::is_empty),
    };
    forwards
        && ["share", "only_through"].iter().all(|key| {
            settings
                .get(key)
                .is_none_or(|value| value.as_str() == Some(""))
        })
}

fn image_hash(profile: &Path) -> Result<String, String> {
    let hash = match read_regular(&profile.join("image-sha256"), 128) {
        Ok(hash) => hash.trim().to_owned(),
        // The first TapShift release supporting Guesthouse used a single pinned image.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound && import_state(profile)?.is_none() =>
        {
            IMAGE_HASH.into()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err("Отсутствует SHA-256 локального образа. Повторите импорт.".into());
        }
        Err(error) => return Err(storage_error(error)),
    };
    if !valid_image_hash(&hash) {
        return Err(
            "Контрольная сумма образа повреждена. Восстановите профиль или повторите импорт."
                .into(),
        );
    }
    Ok(hash)
}

fn valid_image_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn import_state(profile: &Path) -> Result<Option<ImageImport>, String> {
    let state = match read_regular(&profile.join(IMPORT_STATE), 32) {
        Ok(state) if state == "pending\n" => Some(ImageImport::Pending),
        Ok(state) if state == "verified\n" => Some(ImageImport::Verified),
        Ok(state) if state == "secure-pending\n" => Some(ImageImport::SecurePending),
        Ok(state) if state == "secure-verified\n" => Some(ImageImport::SecureVerified),
        Ok(_) => return Err("Запись о проверке локального образа повреждена.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(storage_error(error)),
    };
    // A surviving enrollment record rules out a legacy or ordinary profile.
    if state.is_some_and(ImageImport::secure) {
        secure::seed_hash(profile)?;
    } else if secure::has_seed(profile)? {
        return Err(
            "Повреждена запись защищённого импорта. Повторите prepare-verified-image.".into(),
        );
    }
    Ok(state)
}

fn require_ready_image(profile: &Path) -> Result<bool, String> {
    let state = import_state(profile)?;
    let hash = image_hash(profile)?;
    match state {
        Some(ImageImport::SecureVerified) => {
            secure::check_store(&machine_folder(profile))?;
            Ok(true)
        }
        Some(ImageImport::Verified) => Ok(false),
        None if matches!(hash.as_str(), IMAGE_HASH | image::REVISION) => Ok(false),
        _ => Err(
            "Локальный образ не подтвердил загрузку и штатное выключение. Повторите импорт.".into(),
        ),
    }
}

fn require_built_in_image(profile: &Path) -> Result<(), String> {
    if let Some(state) = import_state(profile)? {
        let command = if state.secure() {
            "prepare-verified-image"
        } else {
            "prepare-image"
        };
        return Err(format!(
            "Для замены локального образа используйте {command} с новыми контрольными суммами."
        ));
    }
    Ok(())
}

fn profile_dirs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(storage_error(error)),
    };
    let mut profiles = Vec::new();
    for entry in entries {
        let entry = entry.map_err(storage_error)?;
        if entry.file_name().to_str().is_some_and(valid_profile_name)
            && entry.file_type().map_err(storage_error)?.is_dir()
        {
            profiles.push(entry.path());
        }
    }
    profiles.sort();
    Ok(profiles)
}

fn list_profiles(root: &Path, active: Option<&Path>) -> Result<String, String> {
    let profiles = profile_dirs(root)?;
    if profiles.is_empty() {
        return Ok("Сохранённых профилей Android 17 нет.".into());
    }
    Ok(profiles
        .into_iter()
        .map(|profile| {
            let name = profile
                .file_name()
                .expect("profile directory name")
                .to_string_lossy();
            let state = match (
                require_ready_image(&profile).and_then(|_| inspect_disks(&profile)),
                active == Some(profile.as_path()),
            ) {
                (Err(error), _) => error,
                (Ok(_), true) => "активный профиль".into(),
                (Ok(_), false) => "доступен для восстановления".into(),
            };
            format!("{name} · {state}")
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn verified_image(path: &Path) -> io::Result<bool> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() != IMAGE_SIZE {
        return Ok(false);
    }
    verified_image_contents(&mut File::open(path)?)
}

fn verified_image_contents(image: &mut File) -> io::Result<bool> {
    image.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let size = io::copy(&mut image.take(IMAGE_SIZE + 1), &mut hash)?;
    Ok(size == IMAGE_SIZE && format!("{:x}", hash.finalize()) == IMAGE_HASH)
}

fn get_image(root: &Path) -> Result<PathBuf, String> {
    let destination = root.join(IMAGE);
    if verified_image(&destination).unwrap_or(false) {
        return Ok(destination);
    }
    let partial = root.join(format!(".{IMAGE}.part"));
    let mut image = open_image_download(&partial)?;
    eprintln!("Загрузка образа Android 17. Размер 1,3 ГиБ.");
    download::ranges(
        &format!("https://files.ruxn.com/p/guesthouse/{IMAGE}"),
        IMAGE_SIZE,
        IMAGE_CHUNK_BYTES,
        Duration::from_secs(30 * 60),
        root,
        &mut image,
    )?;
    if !verified_image_contents(&mut image).map_err(storage_error)? {
        image.set_len(0).map_err(storage_error)?;
        return Err("Образ Android 17 не прошёл проверку SHA-256. Повторите подготовку.".into());
    }
    image.sync_all().map_err(storage_error)?;
    let verified = image.metadata().map_err(storage_error)?;
    let entry = partial.symlink_metadata().map_err(storage_error)?;
    if (verified.dev(), verified.ino()) != (entry.dev(), entry.ino()) || entry.nlink() != 1 {
        return Err("Файл загрузки Android заменён во время проверки.".into());
    }
    fs::rename(&partial, &destination).map_err(storage_error)?;
    Ok(destination)
}

fn open_image_download(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    match options.clone().create_new(true).mode(0o600).open(path) {
        Ok(image) => Ok(image),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let uid = lifecycle::uid()?;
            let entry = path.symlink_metadata().map_err(storage_error)?;
            let invalid = || format!("Небезопасный файл загрузки Android. {}", path.display());
            if !entry.is_file()
                || entry.nlink() != 1
                || entry.uid() != uid
                || entry.mode() & 0o077 != 0
            {
                return Err(invalid());
            }
            let image = options.open(path).map_err(storage_error)?;
            let file = image.metadata().map_err(storage_error)?;
            if (entry.dev(), entry.ino()) != (file.dev(), file.ino()) || file.nlink() != 1 {
                return Err(invalid());
            }
            Ok(image)
        }
        Err(error) => Err(storage_error(error)),
    }
}

fn prepare(root: &Path, host_runtime: &Path) -> Result<String, String> {
    let profile = create_profile(root, host_runtime)?;
    check_stopped_profiles(host_runtime)?;
    // The pointer may already have been replaced if syncing its directory fails.
    activate(root, &profile.keep())?;
    Ok("Профиль готов. Запуск через tapshift pc arm64 start.".into())
}

fn create_profile(root: &Path, host_runtime: &Path) -> Result<tempfile::TempDir, String> {
    // Do not leave an empty profile if the first download is interrupted.
    let tools = Guesthouse::prepare(root, host_runtime)?;
    tools.check_vm()?;
    tools.check_qemu_img()?;
    qemu::launcher(root, &tools.program)?;
    let base = get_image(root)?;
    let (_staging, system_disk) = image::stage(root, &base, &tools.qemu_img())?;
    create_profile_with_disk(root, host_runtime, &system_disk, ProfileImage::BuiltIn)
}

fn new_profile_directory(
    root: &Path,
    source: ProfileImage<'_>,
) -> Result<tempfile::TempDir, String> {
    let profile = tempfile::Builder::new()
        .prefix("profile-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)
        .map_err(storage_error)?;
    let hash = match source {
        ProfileImage::BuiltIn => image::REVISION,
        ProfileImage::Imported(hash) => {
            // Write the marker before Guesthouse can create a restorable machine.
            write_import_state(profile.path(), ImageImport::Pending)?;
            hash
        }
        ProfileImage::Secure(hash) => {
            write_import_state(profile.path(), ImageImport::SecurePending)?;
            hash
        }
    };
    let mut origin = File::create(profile.path().join("image-sha256")).map_err(storage_error)?;
    origin.write_all(hash.as_bytes()).map_err(storage_error)?;
    origin.sync_all().map_err(storage_error)?;
    Ok(profile)
}

fn write_import_state(profile: &Path, state: ImageImport) -> Result<(), String> {
    let contents = match state {
        ImageImport::Pending => b"pending\n".as_slice(),
        ImageImport::Verified => b"verified\n".as_slice(),
        ImageImport::SecurePending => b"secure-pending\n".as_slice(),
        ImageImport::SecureVerified => b"secure-verified\n".as_slice(),
    };
    let mut marker = tempfile::NamedTempFile::new_in(profile).map_err(storage_error)?;
    marker.write_all(contents).map_err(storage_error)?;
    marker.as_file().sync_all().map_err(storage_error)?;
    marker
        .persist(profile.join(IMPORT_STATE))
        .map_err(|error| storage_error(error.error))?;
    sync_directory(profile)
}

fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(storage_error)
}

fn create_profile_with_disk(
    root: &Path,
    host_runtime: &Path,
    system_disk: &Path,
    source: ProfileImage<'_>,
) -> Result<tempfile::TempDir, String> {
    let image = system_disk
        .to_str()
        .ok_or("Guesthouse требует путь к образу в UTF-8.")?;
    let profile = new_profile_directory(root, source)?;
    let path = profile.path();
    let machine = machine_id(path);
    vm(path, host_runtime, &["list"])?;
    vm(
        path,
        host_runtime,
        &[
            "new", &machine, "--kind", "android", "--iso", image, "--play", "off", "--disk", "16",
            "--cores", "4", "--ram", "4",
        ],
    )?;
    vm(path, host_runtime, &["set", &machine, "network", "none"])?;
    if inspect_disks(path)? != Network::Off {
        return Err("Guesthouse не подтвердил отключение сети нового профиля.".into());
    }
    set_profile_disk_permissions(path)?;
    Ok(profile)
}

fn check_stopped_profiles(host_runtime: &Path) -> Result<(), String> {
    for profile in profile_dirs(&host_runtime.join("ts-arm64"))? {
        let name = profile.file_name().expect("profile directory name");
        if running_qmp(&profile)? {
            return Err(format!(
                "Сначала остановите запущенный профиль {}.",
                name.to_string_lossy()
            ));
        }
    }
    Ok(())
}

fn running_qmp(runtime: &Path) -> Result<bool, String> {
    Ok(monitor_state(runtime)? == Monitor::Connected)
}

#[derive(Debug, PartialEq, Eq)]
enum Monitor {
    NoSlots,
    Disconnected,
    Connected,
}

fn monitor_state(runtime: &Path) -> Result<Monitor, String> {
    let entries = match fs::read_dir(runtime.join("guesthouse")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Monitor::NoSlots),
        Err(error) => return Err(storage_error(error)),
    };
    let mut state = Monitor::NoSlots;
    for entry in entries {
        let entry = entry.map_err(storage_error)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("run") || !entry.file_type().map_err(storage_error)?.is_dir() {
            continue;
        }
        // Guesthouse also creates run-notes, outside the run and run-N slots.
        if name != "run-notes" {
            state = Monitor::Disconnected;
        }
        match UnixStream::connect(entry.path().join("qmp.sock")) {
            Ok(_) => return Ok(Monitor::Connected),
            Err(error) if qmp_disconnected(&error) => {}
            Err(error) => return Err(storage_error(error)),
        }
    }
    Ok(state)
}

fn qmp_disconnected(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn activate_when_stopped(root: &Path, host_runtime: &Path, path: &Path) -> Result<(), String> {
    check_stopped_profiles(host_runtime)?;
    require_stopped(path, host_runtime)?;
    if let Ok(Some(active)) = read_profile(root)
        && active != path
    {
        check_previous_slot(&active, host_runtime)?;
    }
    activate(root, path)
}

fn check_previous_slot(previous: &Path, host_runtime: &Path) -> Result<(), String> {
    // Even list/new creates an XDG runtime directory. A damaged machine
    // that never acquired a slot must remain replaceable by repair.
    if monitor_state(&profile_runtime(previous, host_runtime))? != Monitor::NoSlots {
        require_stopped(previous, host_runtime)?;
    }
    Ok(())
}

fn stopped_machine_name<'a>(status: &'a str, machine: &str) -> Option<&'a str> {
    let field = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    if !stopped_status(status) || field("Id:") != Some(machine) {
        return None;
    }
    field("Name:").filter(|name| !name.is_empty())
}

// A disconnected monitor alone doesn't prove that the VM has released
// the disks. Keep the active profile pointer until both checks agree.
fn require_stopped(profile: &Path, host_runtime: &Path) -> Result<String, String> {
    let machine = machine_id(profile);
    let status = vm_with_timeout(profile, host_runtime, &["status", &machine], STATUS_TIMEOUT)?;
    if let Some(name) = stopped_machine_name(&status, &machine)
        && !running_qmp(&profile_runtime(profile, host_runtime))?
    {
        return Ok(name.to_owned());
    }
    Err(format!(
        "Остановка {machine} не подтверждена. Активный профиль не изменён."
    ))
}

fn set_network(profile: &Path, host_runtime: &Path, network: Network) -> Result<(), String> {
    let machine = machine_id(profile);
    if running_qmp(&profile_runtime(profile, host_runtime))?
        || !stopped_status(&vm(profile, host_runtime, &["status", &machine])?)
    {
        return Err("Перед настройкой сети выполните tapshift pc arm64 stop.".into());
    }
    let settings = machine_folder(profile).join("machine.json");
    let text = read_regular(&settings, 128 * 1024).map_err(storage_error)?;
    let config = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    if network == Network::Nat && !nat_settings(&config) {
        return Err(
            "Для исходящего NAT нужен профиль Guesthouse без проброса портов и общих каталогов."
                .into(),
        );
    }
    vm(
        profile,
        host_runtime,
        &["set", &machine, "network", network.setting()],
    )?;
    if inspect_disks(profile)? != network {
        return Err("Guesthouse не подтвердил новую настройку сети.".into());
    }
    Ok(())
}

fn replace_profile(
    root: &Path,
    host_runtime: &Path,
    previous: Option<&Path>,
    network: Network,
) -> Result<String, String> {
    check_stopped_profiles(host_runtime)?;
    if let Some(previous) = previous {
        check_previous_slot(previous, host_runtime)?;
    }
    let replacement = create_profile(root, host_runtime)?;
    activate_verified_profile(root, host_runtime, replacement, network, false)?;
    Ok(previous.map_or_else(
        || "Новый профиль активирован. Сохранённые профили доступны через tapshift pc arm64 profiles.".into(),
        |path| format!("Новый профиль активирован. Прежние диски сохранены в {}.", path.display()),
    ))
}

fn update_legacy_profile(
    root: &Path,
    host_runtime: &Path,
    previous: &Path,
    network: Network,
) -> Result<String, String> {
    check_stopped_profiles(host_runtime)?;
    require_stopped(previous, host_runtime)?;
    let tools = Guesthouse::prepare(root, host_runtime)?;
    tools.check_vm()?;
    tools.check_qemu_img()?;
    qemu::launcher(root, &tools.program)?;
    let qemu_img = tools.qemu_img();
    let old = machine_folder(previous);
    let (_staging, disk) = image::stage_legacy_update(root, &old.join("disk.qcow2"), &qemu_img)?;
    let replacement = create_profile_with_disk(root, host_runtime, &disk, ProfileImage::BuiltIn)?;
    let new = machine_folder(replacement.path());
    let preserve_userdata = image::userdata_needs_preservation(
        &old.join("data.qcow2"),
        &new.join("data.qcow2"),
        &qemu_img,
    )?;
    copy_profile_state(&old, &new)?;
    inspect_disks(replacement.path())?;
    set_profile_disk_permissions(replacement.path())?;
    activate_verified_profile(root, host_runtime, replacement, network, preserve_userdata)?;
    Ok(format!(
        "Android 17 обновлён с сохранением данных. Прежний профиль доступен в {}.",
        previous.display()
    ))
}

fn copy_profile_state(old: &Path, new: &Path) -> Result<(), String> {
    for name in ["data.qcow2", "OVMF_VARS.fd"] {
        let source = old.join(name);
        let info = source.symlink_metadata().map_err(storage_error)?;
        if !info.is_file() || info.uid() != lifecycle::uid()? || info.nlink() != 1 {
            return Err(format!(
                "Ожидался отдельный файл профиля. {}",
                source.display()
            ));
        }
        let copy = clean_command("cp")
            .args(["--reflink=auto", "-T", "--"])
            .arg(&source)
            .arg(new.join(name))
            .output()
            .map_err(storage_error)?;
        if !copy.status.success() {
            return Err(format!(
                "Не удалось перенести данные Android. {}",
                String::from_utf8_lossy(&copy.stderr).trim()
            ));
        }
    }
    let load = |directory: &Path| -> Result<serde_json::Value, String> {
        let text =
            read_regular(&directory.join("machine.json"), 128 * 1024).map_err(storage_error)?;
        serde_json::from_str(&text).map_err(|error| error.to_string())
    };
    let source = load(old)?;
    let mut target = load(new)?;
    for key in [
        "cores",
        "ram_gib",
        "screen",
        "refresh_hz",
        "hdr",
        "sound",
        "mac",
        "vcache_pin",
    ] {
        if let Some(value) = source.get(key) {
            target[key] = value.clone();
        }
    }
    fs::write(new.join("machine.json"), target.to_string()).map_err(storage_error)
}

fn activate_verified_profile(
    root: &Path,
    host_runtime: &Path,
    mut staging: tempfile::TempDir,
    network: Network,
    preserve_userdata: bool,
) -> Result<(), String> {
    // Keep the staging directory even if Guesthouse starts and then fails to stop.
    staging.disable_cleanup(true);
    let replacement = staging.path().to_owned();
    let result = if import_state(&replacement)? == Some(ImageImport::SecurePending) {
        // A fresh format can succeed even when the next boot cannot reopen /data.
        // Keep both boots offline, with the original profile still active.
        test_profile_boot(&replacement, host_runtime, |log| {
            secure::check_import(log, None)
        })
        .and_then(|id| {
            test_profile_boot(&replacement, host_runtime, |log| {
                secure::check_import(log, Some(&id)).map(|_| ())
            })
            .map_err(|error| format!("Повторная загрузка Android не прошла проверку. {error}"))
        })
    } else {
        test_profile_boot(&replacement, host_runtime, |log| {
            if preserve_userdata {
                confirm_reused_userdata(log)?;
            }
            Ok(())
        })
    };
    if let Err(error) = result {
        // A failed fresh import can occupy several GiB. Never discard an existing
        // profile, a migration, or a disk that Guesthouse might still be using.
        if !preserve_userdata
            && network == Network::Off
            && matches!(
                import_state(&replacement),
                Ok(Some(ImageImport::SecurePending))
            )
            && read_profile(root).is_ok_and(|active| active.as_ref() != Some(&replacement))
            && require_stopped(&replacement, host_runtime).is_ok()
        {
            staging
                .close()
                .map_err(|cleanup| format!("{error}\n{}", storage_error(cleanup)))?;
            return Err(format!("Новый профиль не активирован. {error}"));
        }
        return Err(format!(
            "Новый профиль не активирован. {}. {error}",
            replacement.display()
        ));
    }
    if network == Network::Nat {
        set_network(&replacement, host_runtime, network)?;
    }
    match import_state(&replacement)? {
        Some(ImageImport::Pending) => write_import_state(&replacement, ImageImport::Verified)?,
        Some(ImageImport::SecurePending) => {
            write_import_state(&replacement, ImageImport::SecureVerified)?;
        }
        _ => {}
    }
    activate_when_stopped(root, host_runtime, &replacement)
}

// Always attempt shutdown, even if the storage check or opening the log fails.
fn test_profile_boot<T>(
    replacement: &Path,
    host_runtime: &Path,
    check: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let machine = machine_id(replacement);
    let boot = vm(replacement, host_runtime, &["start", &machine])
        .and_then(|_| wait_for_boot(replacement, host_runtime, BOOT_TIMEOUT));
    let result = boot.as_deref().map_err(Clone::clone).and_then(check);
    let shutdown_log = boot.as_ref().ok().map(|log| {
        let mut file = File::open(log)?;
        file.seek(SeekFrom::End(0))?;
        Ok::<_, io::Error>(file)
    });
    let shutdown = if boot.is_ok() {
        request_stop(replacement, host_runtime)
    } else {
        vm(replacement, host_runtime, &["stop", &machine])
    };
    let shutdown = shutdown.map_err(|error| {
        let name = replacement
            .file_name()
            .expect("profile directory name")
            .to_string_lossy();
        let error = match &boot {
            Ok(_) => error,
            Err(boot_error) => format!("{boot_error}\n{error}"),
        };
        format!(
            "Не удалось остановить новый профиль {name}. {error}\nПовторите tapshift pc arm64 stop {name}."
        )
    })?;
    if let Err(error) = boot {
        return Err(format!("{error}\n{shutdown}"));
    }
    if shutdown_state(&shutdown, &machine)? != Shutdown::Stopped {
        return Err(format!(
            "Guesthouse не подтвердил штатное выключение.\n{shutdown}"
        ));
    }
    let guest_powered_down = shutdown_log
        .expect("a successful start has a serial log")
        .and_then(guest_powered_down)
        .map_err(storage_error)?;
    if !guest_powered_down {
        return Err("В журнале Android нет подтверждения выключения.".into());
    }
    result
}

fn started_here(report: &str, machine: &str) -> bool {
    let started = format!("{machine} is running.");
    report
        .lines()
        .last()
        .is_some_and(|line| line.trim() == started)
}

#[derive(Debug, PartialEq, Eq)]
enum Shutdown {
    Stopped,
    AlreadyOff,
}

fn shutdown_state(report: &str, machine: &str) -> Result<Shutdown, String> {
    // Guesthouse 0.19.1 returns success even after terminating QEMU. The
    // warning can be part of a longer note and precedes "NAME is off.".
    if report.contains(FORCED_SHUTDOWN) {
        return Err(format!(
            "Guesthouse принудительно выключил {machine}. Android мог не сохранить последние изменения.\n{report}"
        ));
    }
    let last = report.trim_end().lines().next_back().unwrap_or("").trim();
    if last == format!("{machine} is off.") {
        Ok(Shutdown::Stopped)
    } else if last == format!("{machine} is already off.") {
        Ok(Shutdown::AlreadyOff)
    } else {
        Err(format!(
            "Guesthouse не подтвердил остановку {machine}.\n{report}"
        ))
    }
}

fn guest_powered_down(log: File) -> io::Result<bool> {
    let mut output = Vec::new();
    log.take(2 * 1024 * 1024).read_to_end(&mut output)?;
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .any(|line| line.trim_end().ends_with("] reboot: Power down")))
}

fn confirm_reused_userdata(log: &Path) -> Result<(), String> {
    let report = read_regular(log, 16 * 1024 * 1024).map_err(storage_error)?;
    if reused_userdata(&report) {
        Ok(())
    } else {
        Err("Android не подтвердил подключение существующего зашифрованного диска данных.".into())
    }
}

fn reused_userdata(log: &str) -> bool {
    let format = "vdc cryptfs encryptFstab /dev/block/vdb /data";
    let mount = "vdc cryptfs mountFstab /dev/block/vdb /data";
    !log.contains(format)
        && log.split_once(mount).is_some_and(|(_, following)| {
            following.lines().any(|line| {
                line.contains("init: Command 'mount_all --late'")
                    && line.trim_end().ends_with(" and succeeded")
            })
        })
}

fn boot_confirmed(log: &str) -> bool {
    log.lines().any(|line| {
        line.contains(
            "init: processing action (sys.boot_completed=1) from (/system/etc/init/hw/init.rc:",
        )
    })
}

fn slot_runtime(profile: &Path, host_runtime: &Path, slot: u32) -> PathBuf {
    let runs = profile_runtime(profile, host_runtime).join("guesthouse");
    if slot == 0 {
        runs.join("run")
    } else {
        runs.join(format!("run-{slot}"))
    }
}

#[derive(Default)]
struct BootLog {
    previous_file: Option<(u64, u64)>,
    offset: u64,
}

impl BootLog {
    fn confirmed(&mut self, log: &Path) -> io::Result<bool> {
        let mut file = File::open(log)?;
        let metadata = file.metadata()?;
        let identity = (metadata.dev(), metadata.ino());
        if self.previous_file != Some(identity) || metadata.len() < self.offset {
            self.offset = 0;
            self.previous_file = Some(identity);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut output = Vec::new();
        file.take(2 * 1024 * 1024).read_to_end(&mut output)?;
        // Keep enough bytes to match a message that spans two reads.
        self.offset += output.len().saturating_sub(256) as u64;
        Ok(boot_confirmed(&String::from_utf8_lossy(&output)))
    }
}

fn stop_profile(profile: &Path, host_runtime: &Path) -> Result<String, String> {
    let report = request_stop(profile, host_runtime)?;
    // The human-readable stop message uses the display name, not the id.
    let name =
        require_stopped(profile, host_runtime).map_err(|error| format!("{error}\n{report}"))?;
    shutdown_state(&report, &name)?;
    Ok(report)
}

fn request_stop(profile: &Path, host_runtime: &Path) -> Result<String, String> {
    let machine = machine_id(profile);
    let started = Instant::now();
    wait_for_shutdown_ready(
        profile,
        host_runtime,
        &machine,
        started + SHUTDOWN_BOOT_GRACE,
    );
    vm_with_timeout(
        profile,
        host_runtime,
        &["stop", &machine],
        SHUTDOWN_TIMEOUT.saturating_sub(started.elapsed()),
    )
    .map_err(|error| {
        match vm_with_timeout(profile, host_runtime, &["status", &machine], STATUS_TIMEOUT) {
            Ok(status) => format!("{error}\n{status}"),
            Err(_) => error,
        }
    })
}

fn wait_for_shutdown_ready(profile: &Path, host_runtime: &Path, machine: &str, deadline: Instant) {
    let mut slot = None;
    let mut log = BootLog::default();
    let mut waiting = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            eprintln!(
                "Готовность Android к выключению не подтверждена. Guesthouse выполнит свою процедуру остановки."
            );
            return;
        }
        let Ok(status) = vm_with_timeout(
            profile,
            host_runtime,
            &["status", machine],
            remaining.min(STATUS_TIMEOUT),
        ) else {
            return;
        };
        if let Some(running) = running_slot(&status) {
            if slot.is_some_and(|slot| slot != running) {
                return;
            }
            slot = Some(running);
            let path = slot_runtime(profile, host_runtime, running).join("serial.log");
            match log.confirmed(&path) {
                Ok(true) => {
                    // The boot broadcast that configures the power key follows the init marker.
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(remaining.min(Duration::from_secs(1)));
                    return;
                }
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return,
            }
        } else if !matches!(vm_state(&status), Some("Starting" | "Stopping")) {
            return;
        }
        if !waiting {
            eprintln!("Ожидаем готовности Android к штатному выключению.");
            waiting = true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(STATUS_TIMEOUT));
    }
}

fn wait_for_boot(
    profile: &Path,
    host_runtime: &Path,
    timeout: Duration,
) -> Result<PathBuf, String> {
    let machine = machine_id(profile);
    let status = vm(profile, host_runtime, &["status", &machine])?;
    let slot = running_slot(&status)
        .ok_or_else(|| format!("Guesthouse не подтвердил запуск профиля Android 17.\n{status}"))?;
    let directory = slot_runtime(profile, host_runtime, slot);
    let log = directory.join("serial.log");
    let qmp = directory.join("qmp.sock");
    let deadline = Instant::now() + timeout;
    let import = import_state(profile)?;
    let secure = import.is_some_and(ImageImport::secure);
    let mut reader = BootLog::default();
    loop {
        let ready = if secure {
            secure::boot_ready(&log)
        } else {
            reader.confirmed(&log)
        };
        match ready {
            Ok(true) => {
                if UnixStream::connect(&qmp).is_ok()
                    && running_slot(&vm(profile, host_runtime, &["status", &machine])?)
                        == Some(slot)
                {
                    return Ok(log);
                }
                return Err("Android 17 завершил загрузку, но Guesthouse больше не подтверждает работающую ВМ.".into());
            }
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if secure && error.kind() == io::ErrorKind::Other => {
                if import == Some(ImageImport::SecurePending) && secure::stalled_in_firmware(&log) {
                    // This is a new, offline profile. No OS or user session has started.
                    vm(profile, host_runtime, &["off", &machine])
                        .map_err(|shutdown| format!("{error}\n{shutdown}"))?;
                }
                return Err(error.to_string());
            }
            Err(error) => return Err(storage_error(error)),
        }
        if let Err(error) = UnixStream::connect(&qmp) {
            if !qmp_disconnected(&error) {
                return Err(storage_error(error));
            }
            // Guesthouse checks the process independently of its monitor socket.
            if let Ok(status) = vm(profile, host_runtime, &["status", &machine])
                && stopped_status(&status)
            {
                return Err(format!(
                    "ВМ Android 17 завершилась до окончания загрузки.\n{status}\nЖурнал {}.",
                    log.display()
                ));
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "Android 17 не подтвердил загрузку. Журнал {}.",
                log.display()
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_secs(2)));
    }
}

fn stopped_status(status: &str) -> bool {
    vm_state(status) == Some("Off")
}

fn vm_state(status: &str) -> Option<&str> {
    let state = status
        .lines()
        .find_map(|line| line.trim().strip_prefix("State: "))?;
    Some(state.split(':').next()?.trim())
}

fn running_slot(status: &str) -> Option<u32> {
    if vm_state(status) != Some("Running") {
        return None;
    }
    status
        .lines()
        .find_map(|line| line.strip_prefix("Slot:"))
        .and_then(|slot| slot.trim().parse::<u32>().ok())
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
    sync_directory(root)
}

fn profile_runtime(profile: &Path, host_runtime: &Path) -> PathBuf {
    host_runtime
        .join("ts-arm64")
        .join(profile.file_name().expect("profile directory name"))
}

struct Guesthouse {
    vm: PathBuf,
    program: PathBuf,
    bin: Option<PathBuf>,
}

impl Guesthouse {
    fn system() -> Result<Self, String> {
        let vm = command_path("guesthouse-vm")
            .ok_or("Guesthouse не установлен. Используйте tapshift pc arm64 prepare.")?;
        let vm = vm.canonicalize().map_err(storage_error)?;
        let program = vm
            .parent()
            .ok_or("Не удалось определить каталог Guesthouse.")?
            .to_owned();
        Ok(Self {
            vm,
            program,
            bin: None,
        })
    }

    fn managed(tools: bootstrap::ManagedTools) -> Self {
        Self {
            vm: tools.program.join("guesthouse-vm"),
            program: tools.program,
            bin: Some(tools.bin),
        }
    }

    fn find(root: &Path, complete: bool) -> Result<Self, String> {
        let installed = if complete {
            bootstrap::installed(root)
        } else {
            bootstrap::installed_for_control(root)
        };
        match installed? {
            Some(tools) => Ok(Self::managed(tools)),
            None => Self::system(),
        }
    }

    fn prepare(root: &Path, host_runtime: &Path) -> Result<Self, String> {
        // The QEMU companion was built and verified against this
        // exact signed Guesthouse release and its original shared libraries.
        if qemu::has_qemu_companion()? {
            return bootstrap::install(root, host_runtime).map(Self::managed);
        }
        match bootstrap::installed(root) {
            Ok(Some(tools)) => return Ok(Self::managed(tools)),
            Ok(None) => {
                if let Ok(system) = Self::system()
                    && command_path("qemu-img").is_some()
                    && qemu::bundled(&system.program)
                {
                    return Ok(system);
                }
            }
            Err(_) => {}
        }
        bootstrap::install(root, host_runtime).map(Self::managed)
    }

    fn apply(&self, command: &mut Command) -> Result<(), String> {
        command.env("GUESTHOUSE_PROGRAM", &self.program);
        if let Some(bin) = &self.bin {
            let path = env::join_paths(
                std::iter::once(bin.clone()).chain(env::split_paths(&system_path())),
            )
            .map_err(|error| format!("Не удалось указать каталог qemu-img. {error}"))?;
            command.env("PATH", path);
        }
        Ok(())
    }

    fn qemu_img(&self) -> PathBuf {
        self.bin
            .as_ref()
            .map_or_else(|| PathBuf::from("qemu-img"), |bin| bin.join("qemu-img"))
    }

    fn check_qemu_img(&self) -> Result<(), String> {
        let output = clean_command("timeout")
            .args(["--signal=KILL", "3s"])
            .arg(self.qemu_img())
            .arg("--version")
            .output()
            .map_err(storage_error)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "Для подготовки дисков нужен рабочий qemu-img. {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    fn check_vm(&self) -> Result<(), String> {
        let output = clean_command("timeout")
            .args(["--signal=KILL", "3s"])
            .arg(&self.vm)
            .arg("--help")
            .output()
            .map_err(storage_error)?;
        if !output.status.success() {
            return Err(format!(
                "Guesthouse не запускается. {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }
}

fn system_path() -> std::ffi::OsString {
    env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into())
}

fn command_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&system_path())
        .map(|dir| dir.join(name))
        .find(|path| qemu::executable(path))
}

fn environment(command: &mut Command, profile: &Path, host_runtime: &Path) -> Result<(), String> {
    // Separate Guesthouse runtime sockets even from the user's own Guesthouse machines.
    let runtime = profile_runtime(profile, host_runtime);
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
    vm_with_timeout(profile, host_runtime, args, VM_TIMEOUT)
}

fn vm_with_timeout(
    profile: &Path,
    host_runtime: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let root = profile
        .parent()
        .expect("profile directory inside data root");
    // Keep status and stop available if a dependency used only at startup
    // has disappeared from the private tool installation.
    let control = matches!(args.first(), Some(&("status" | "stop" | "off")));
    let tools = Guesthouse::find(root, !control)?;
    let mut command = clean_command("timeout");
    command
        .arg("--kill-after=1s")
        .arg(format!("{:.3}s", timeout.as_secs_f64().max(0.001)))
        .arg(&tools.vm)
        .args(args);
    environment(&mut command, profile, host_runtime)?;
    tools.apply(&mut command)?;
    let previous = qemu::selected(profile)?;
    let qemu = if args.first() == Some(&"start")
        && !running_qmp(&profile_runtime(profile, host_runtime))?
        // A missing socket does not prove that the process is gone. Check
        // Guesthouse's process status with its original launcher identity.
        && (previous.is_none()
            || stopped_status(&vm(profile, host_runtime, &["status", &machine_id(profile)])?))
    {
        let secure = import_state(profile)?.is_some_and(ImageImport::secure);
        if secure {
            secure::check_firmware()?;
            secure::check_store(&machine_folder(profile))?;
        }
        Some(qemu::select_for_start(profile, &tools.program, secure)?)
    } else {
        previous
    };
    if let Some(qemu) = qemu {
        command.env("QEMU", qemu);
    }
    let output = command
        .output()
        .map_err(|error| format!("Не удалось вызвать Guesthouse: {error}"))?;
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

fn open_screen(
    profile: &Path,
    host_runtime: &Path,
    touch: bool,
    input: Option<&crate::controls::AndroidInputSettings>,
) -> Result<(), String> {
    let root = profile
        .parent()
        .expect("profile directory inside data root");
    let tools = Guesthouse::find(root, true)?;
    let installed = tools.program.join("guesthouse-screen");
    let bundled = if tools.bin.is_some() {
        packaged_screen(root)?
    } else {
        None
    };
    let program = bundled.unwrap_or_else(|| {
        if installed.is_file() {
            installed
        } else {
            PathBuf::from("guesthouse-screen")
        }
    });
    let mut command = clean_command(&program);
    command
        .arg(machine_id(profile))
        .env("TAPSHIFT_ANDROID_TOUCH", if touch { "1" } else { "0" })
        .env_remove("TAPSHIFT_ANDROID_STICK")
        .env_remove("TAPSHIFT_ANDROID_GAMEPAD")
        .stdout(Stdio::null());
    if let Some(input) = input {
        command.env("TAPSHIFT_ANDROID_STICK", &input.stick);
        if let Some(gamepad) = &input.gamepad {
            command.env("TAPSHIFT_ANDROID_GAMEPAD", gamepad);
        }
    }
    environment(&mut command, profile, host_runtime)?;
    tools.apply(&mut command)?;
    if let Some(qemu) = qemu::selected(profile)? {
        command.env("QEMU", qemu);
    }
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

fn packaged_screen_dir() -> Result<Option<PathBuf>, String> {
    let app = env::current_exe().map_err(storage_error)?;
    Ok(app
        .ancestors()
        .nth(2)
        .map(|prefix| prefix.join("lib/tapshift/screen")))
}

fn packaged_screen(root: &Path) -> Result<Option<PathBuf>, String> {
    let Some(directory) = packaged_screen_dir()? else {
        return Ok(None);
    };
    let program = directory.join("guesthouse-screen");
    let expected = match read_regular(&directory.join("guesthouse-screen.sha256"), 65) {
        Ok(expected) => expected,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && program
                    .symlink_metadata()
                    .is_err_and(|entry| entry.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(format!(
                "Комплект программы просмотра Android повреждён. {error}"
            ));
        }
    };
    let expected = expected.trim();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Программа просмотра Android не прошла проверку SHA-256.".into());
    }
    // The viewer is still running after the AppImage mount has gone away.
    let cached = root.join(format!("guesthouse-screen-{expected}"));
    if verified_screen(&cached, expected) {
        return Ok(Some(cached));
    }
    if !program.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("Комплект программы просмотра Android повреждён.".into());
    }
    let mut staged = tempfile::NamedTempFile::new_in(root).map_err(storage_error)?;
    io::copy(
        &mut File::open(program).map_err(storage_error)?,
        staged.as_file_mut(),
    )
    .map_err(storage_error)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))
        .map_err(storage_error)?;
    if !verified_screen(staged.path(), expected) {
        return Err("Программа просмотра Android не прошла проверку SHA-256.".into());
    }
    staged.as_file().sync_all().map_err(storage_error)?;
    staged
        .persist(&cached)
        .map_err(|error| storage_error(error.error))?;
    Ok(Some(cached))
}

fn verified_screen(path: &Path, expected: &str) -> bool {
    let mut digest = Sha256::new();
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o7777 == 0o700 && meta.nlink() == 1)
        && File::open(path)
            .and_then(|mut file| io::copy(&mut file, &mut digest))
            .is_ok()
        && format!("{:x}", digest.finalize()) == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_requires_the_existing_encrypted_data_mount() {
        let mount =
            "init: Calling: /system/bin/vdc cryptfs mountFstab /dev/block/vdb /data false\r\n";
        let success =
            "init: Command 'mount_all --late' action=late-fs took 188ms and succeeded\r\n";
        let reformat = "init: Calling: /system/bin/vdc cryptfs encryptFstab /dev/block/vdb /data true ext4\r\n";
        assert!(reused_userdata(&format!("{mount}{success}")));
        assert!(!reused_userdata(&format!("{reformat}{mount}{success}")));
        assert!(!reused_userdata(&format!("{success}{mount}")));
        assert!(!reused_userdata(mount));
    }

    #[test]
    fn incorrect_import_pin_preserves_the_active_profile() {
        let root = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let previous = root.path().join("profile-ABCDEF");
        fs::create_dir(&previous).unwrap();
        activate(root.path(), &previous).unwrap();
        let source = root.path().join("source.qcow2");
        let original = [71; 4096];
        fs::write(&source, original).unwrap();

        let error =
            prepare_pinned_profile(root.path(), runtime.path(), &source, &"0".repeat(64), None)
                .unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert_eq!(read_profile(root.path()).unwrap(), Some(previous.clone()));
        assert_eq!(profile_dirs(root.path()).unwrap(), vec![previous]);
        assert_eq!(fs::read(source).unwrap(), original);
    }

    #[test]
    fn reconnecting_to_a_running_vm_does_not_take_ownership() {
        let name = "tapshift-profile-abc123";
        assert!(started_here(
            &format!("Note: GPU\n{name} is running.\n"),
            name
        ));
        assert!(!started_here(&format!("{name} is already running."), name));
        assert!(!started_here("tapshift-profile-xyz789 is running.", name));
        assert!(!started_here("", name));
    }

    #[test]
    fn a_protected_import_cannot_be_downgraded_or_reseeded() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("enrolled.fd");
        let bytes = vec![37u8; 128 * 1024];
        let digest = format!("{:x}", Sha256::digest(&bytes));
        fs::write(&input, &bytes).unwrap();
        assert!(secure::load_vars(&input, &"0".repeat(64)).is_err());
        let link = root.path().join("link");
        symlink(&input, &link).unwrap();
        assert!(secure::load_vars(&link, &digest).is_err());
        let vars = secure::load_vars(&input, &digest).unwrap();

        // Even a built-in disk digest cannot silently switch off Secure Boot.
        let dir = new_profile_directory(root.path(), ProfileImage::Secure(IMAGE_HASH)).unwrap();
        let profile = dir.path();
        let machine = machine_folder(profile);
        fs::create_dir_all(&machine).unwrap();
        let store = machine.join("OVMF_VARS.fd");
        fs::write(&store, vec![0u8; bytes.len()]).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o600)).unwrap();
        secure::install_vars(profile, &machine, &vars, &digest).unwrap();
        assert!(require_ready_image(profile).is_err());
        write_import_state(profile, ImageImport::SecureVerified).unwrap();
        assert!(require_ready_image(profile).unwrap());
        assert_eq!(fs::read(&store).unwrap(), bytes);
        // A guest's NVRAM is writable, the pin describes only the original seed.
        let changed = vec![16u8; bytes.len()];
        fs::write(&store, &changed).unwrap();
        assert!(require_ready_image(profile).unwrap());
        assert!(secure::install_vars(profile, &machine, &vars, &digest).is_err());
        assert_eq!(fs::read(&store).unwrap(), changed);
        assert_eq!(secure::seed_hash(profile).unwrap(), digest);
        assert_eq!(fs::read(input).unwrap(), bytes);
        assert!(
            require_built_in_image(profile)
                .unwrap_err()
                .contains("prepare-verified-image")
        );
        write_import_state(profile, ImageImport::Verified).unwrap();
        assert!(require_ready_image(profile).is_err());
        fs::remove_file(profile.join(IMPORT_STATE)).unwrap();
        assert!(require_ready_image(profile).is_err());
        assert!(require_built_in_image(profile).is_err());
        write_import_state(profile, ImageImport::SecureVerified).unwrap();
        fs::write(store, "truncated").unwrap();
        assert!(require_ready_image(profile).is_err());
        fs::remove_file(profile.join("uefi-vars-sha256")).unwrap();
        assert!(import_state(profile).is_err());
    }

    #[test]
    fn shutdown_matches_the_display_name_only_after_checking_the_machine_id() {
        let id = "tapshift-profile-abc123";
        let status = format!("Name:  Android 17\nId:    {id}\nKind:  plain\nState: Off");
        let name = stopped_machine_name(&status, id).unwrap();
        assert_eq!(
            shutdown_state("Android 17 is off.", name),
            Ok(Shutdown::Stopped)
        );
        assert_eq!(
            stopped_machine_name(&status, "tapshift-profile-abc124"),
            None
        );
        assert_eq!(
            stopped_machine_name(&status.replace("Off", "Running"), id),
            None
        );
        assert_eq!(stopped_machine_name("State: Off", id), None);
    }

    #[test]
    fn shutdown_requires_the_requested_machine_and_rejects_forced_power_loss() {
        let machine = "tapshift-profile-abc123";
        let reported = |text: &str| shutdown_state(text, machine);
        assert_eq!(
            reported(&format!("{machine} is already off.")),
            Ok(Shutdown::AlreadyOff)
        );
        let stopped = format!("Shutting down\n{machine} is off.\n");
        assert_eq!(reported(&stopped), Ok(Shutdown::Stopped));
        for warning in [
            "Note: The guest did not shut down in time, so the VM was turned off.",
            "Note: Other message. The guest did not shut down in time, so the VM was turned off.",
        ] {
            for output in [
                format!("{warning}\n{stopped}"),
                format!("{stopped}{warning}"),
            ] {
                assert!(reported(&output).unwrap_err().contains("принудительно"));
            }
        }
        assert!(reported("tapshift-profile-other1 is off.").is_err());
        assert!(reported(&format!("{stopped}{machine} is running.")).is_err());
        assert!(reported("Shutting down").is_err());
    }

    #[test]
    fn an_import_without_clean_shutdown_cannot_be_restored() {
        let root = tempfile::tempdir().unwrap();
        let hash = "1".repeat(64);
        let profile = new_profile_directory(root.path(), ProfileImage::Imported(&hash)).unwrap();
        assert_eq!(image_hash(profile.path()).unwrap(), hash);
        assert!(import_state(profile.path()).unwrap() == Some(ImageImport::Pending));
        assert!(require_ready_image(profile.path()).is_err());
        assert!(require_built_in_image(profile.path()).is_err());

        let mut serial = tempfile::tempfile().unwrap();
        serial
            .write_all(b"[    4.010][ T1] reboot: Power down\n")
            .unwrap();
        let offset = serial.stream_position().unwrap();
        assert!(!guest_powered_down(serial.try_clone().unwrap()).unwrap());
        serial
            .write_all(b"[   75.412][ T1] reboot: Power down\r\n")
            .unwrap();
        serial.seek(SeekFrom::Start(offset)).unwrap();
        assert!(guest_powered_down(serial).unwrap());

        write_import_state(profile.path(), ImageImport::Verified).unwrap();
        assert!(require_ready_image(profile.path()).is_ok());
        assert!(require_built_in_image(profile.path()).is_err());
        fs::remove_file(profile.path().join("image-sha256")).unwrap();
        assert!(require_ready_image(profile.path()).is_err());
        assert!(image_hash(profile.path()).is_err());

        fs::remove_file(profile.path().join(IMPORT_STATE)).unwrap();
        fs::write(profile.path().join("image-sha256"), hash).unwrap();
        assert!(require_ready_image(profile.path()).is_err());

        let built_in = new_profile_directory(root.path(), ProfileImage::BuiltIn).unwrap();
        assert!(require_ready_image(built_in.path()).is_ok());
        assert!(require_built_in_image(built_in.path()).is_ok());
        fs::remove_file(built_in.path().join("image-sha256")).unwrap();
        assert_eq!(image_hash(built_in.path()).unwrap(), IMAGE_HASH);
        assert!(require_ready_image(built_in.path()).is_ok());
    }

    #[test]
    fn prepared_profile_disks_are_private_and_writable() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile-Abc123");
        let directory = machine_folder(&profile);
        fs::create_dir_all(&directory).unwrap();
        for name in ["disk.qcow2", "data.qcow2", "OVMF_VARS.fd"] {
            let file = directory.join(name);
            fs::write(&file, b"disk contents").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        }
        set_profile_disk_permissions(&profile).unwrap();
        let disk = directory.join("disk.qcow2");
        assert_eq!(disk.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&disk).unwrap(), b"disk contents");

        fs::hard_link(&disk, root.path().join("shared-disk")).unwrap();
        assert!(set_profile_disk_permissions(&profile).is_err());
    }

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
        assert_eq!(read_profile(root.path()).unwrap(), Some(profile.clone()));
        let link = root.path().join("linked-active");
        std::os::unix::fs::symlink(&active, &link).unwrap();
        assert_eq!(
            read_regular(&link, 128).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::write(&active, " ".repeat(129)).unwrap();
        assert!(read_profile(root.path()).is_err());
    }

    #[test]
    fn refuses_incomplete_or_externally_configured_profiles() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile-tSt123");
        let directory = machine_folder(&profile);
        fs::create_dir_all(&directory).unwrap();
        let config_path = directory.join("machine.json");
        let mut settings = serde_json::json!({
            "disk": directory.join("disk.qcow2"),
            "android_data": directory.join("data.qcow2"),
            "vars": directory.join("OVMF_VARS.fd"),
            "network_mode": "none",
        });
        fs::write(&config_path, settings.to_string()).unwrap();
        assert!(inspect_disks(&profile).is_err());
        for file in ["disk.qcow2", "data.qcow2", "OVMF_VARS.fd"] {
            fs::write(directory.join(file), b"QFI\xfb").unwrap();
        }
        assert_eq!(inspect_disks(&profile).unwrap(), Network::Off);
        settings["network_mode"] = "nat".into();
        fs::write(&config_path, settings.to_string()).unwrap();
        assert_eq!(inspect_disks(&profile).unwrap(), Network::Nat);
        for (key, value) in [
            (
                "forwards",
                serde_json::json!([{"host": 5555, "guest": 5555}]),
            ),
            ("share", "shared".into()),
            ("only_through", "wg0".into()),
            ("passt", true.into()),
            ("start_without_jail", true.into()),
        ] {
            settings[key] = value;
            fs::write(&config_path, settings.to_string()).unwrap();
            assert!(inspect_disks(&profile).is_err(), "accepted {key}");
            settings.as_object_mut().unwrap().remove(key);
        }
        settings["network_mode"] = "bridged".into();
        fs::write(&config_path, settings.to_string()).unwrap();
        assert!(inspect_disks(&profile).is_err());
        settings["network_mode"] = "none".into();
        settings["android_play"] = true.into();
        fs::write(&config_path, settings.to_string()).unwrap();
        assert!(inspect_disks(&profile).is_err());
    }

    #[test]
    fn android_boot_requires_init_readiness() {
        assert!(!boot_confirmed(
            "Guesthouse VM started\nWaiting for Android sys.boot_completed=1"
        ));
        assert!(boot_confirmed(
            "[ 82.4][ T1] init: processing action (sys.boot_completed=1) from (/system/etc/init/hw/init.rc:1281)\r\n"
        ));
        assert_eq!(running_slot("State: Off\nSlot: 0"), None);
        assert_eq!(running_slot("State: Running\nSlot: 2"), Some(2));
    }

    #[test]
    fn boot_log_keeps_partial_markers_and_restarts_at_rotation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("serial.log");
        let mut reader = BootLog::default();
        let beginning = "init: processing action (sys.boot_com";
        let end = "pleted=1) from (/system/etc/init/hw/init.rc:1281)\n";
        fs::write(&path, format!("{}{beginning}", "x\n".repeat(256))).unwrap();
        assert!(!reader.confirmed(&path).unwrap());
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(end.as_bytes())
            .unwrap();
        assert!(reader.confirmed(&path).unwrap());
        fs::rename(&path, directory.path().join("previous.log")).unwrap();
        fs::write(&path, format!("{beginning}{end}{}", "x\n".repeat(256))).unwrap();
        assert!(reader.confirmed(&path).unwrap());
    }

    #[test]
    fn repair_distinguishes_an_unused_runtime_from_a_disconnected_monitor() {
        let runtime = tempfile::tempdir().unwrap();
        let previous = runtime.path().join("profile-ABC123");
        let path = profile_runtime(&previous, runtime.path());
        fs::create_dir_all(&path).unwrap();
        check_previous_slot(&previous, runtime.path()).unwrap();
        fs::create_dir_all(path.join("guesthouse/run-notes")).unwrap();
        check_previous_slot(&previous, runtime.path()).unwrap();
        for slot in [0, 3] {
            let directory = slot_runtime(&previous, runtime.path(), slot);
            fs::create_dir(&directory).unwrap();
            assert_eq!(monitor_state(&path).unwrap(), Monitor::Disconnected);
            fs::remove_dir(directory).unwrap();
        }
    }

    #[test]
    fn profile_selection_does_not_ignore_a_running_guest_with_missing_data() {
        let runtime = tempfile::tempdir().unwrap();
        let profile_runtime = runtime.path().join("ts-arm64/profile-Gone00");
        let directory = profile_runtime.join("guesthouse/run");
        fs::create_dir_all(&directory).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(directory.join("qmp.sock")).unwrap();
        assert!(check_stopped_profiles(runtime.path()).is_err());
        drop(listener);
        // A parallel test can have forked while the listener was open. Its
        // close-on-exec descriptor disappears once that child has executed.
        let deadline = Instant::now() + Duration::from_secs(2);
        while running_qmp(&profile_runtime).unwrap() {
            assert!(
                Instant::now() < deadline,
                "closed listener still accepts connections"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(check_stopped_profiles(runtime.path()).is_ok());
    }
}
