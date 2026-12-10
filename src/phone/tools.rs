use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const RELEASE: &str = "v5.0.1";

type FileSignature = (&'static str, u64, &'static str);

struct Bundle {
    archive: &'static str,
    directory: &'static str,
    size: u64,
    sha256: &'static str,
    adb: &'static str,
    scrcpy: &'static str,
    files: &'static [FileSignature],
}

// From the pinned Genymobile release's SHA256SUMS.txt.
#[cfg(target_os = "linux")]
const BUNDLE: Bundle = Bundle {
    archive: "scrcpy-linux-x86_64-v5.0.1.tar.gz",
    directory: "scrcpy-linux-x86_64-v5.0.1",
    size: 17_883_742,
    sha256: "9f969d30cc574816077edecda65719c1c70b0aee1df1ba5fa00779ac07b8fd6e",
    adb: "adb",
    scrcpy: "scrcpy",
    files: &[
        (
            "adb",
            10_642_368,
            "a902be8f45c6c62e76c9efaf6947a0fa747c9cabd89a2ac8e0d16ecb30b3ed01",
        ),
        (
            "scrcpy",
            34_305_128,
            "21d7e9b10bf9eae86b4d3070a5beff13eaaba33e4e6d1e25575ca3e2473228b7",
        ),
        (
            "scrcpy-server",
            733_930,
            "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536",
        ),
    ],
};

#[cfg(windows)]
const BUNDLE: Bundle = Bundle {
    archive: "scrcpy-win64-v5.0.1.zip",
    directory: "scrcpy-win64-v5.0.1",
    size: 11_264_634,
    sha256: "b12a2c4ee8be317422451fc7dcf8ee20a71b5ea7ef9ad73ddd825a25316227a5",
    adb: "adb.exe",
    scrcpy: "scrcpy.exe",
    files: &[
        (
            "adb.exe",
            8_273_560,
            "b4a6b455702684652cccf7b46258b29e653538904359a58fd4931cf3ef286b3f",
        ),
        (
            "scrcpy.exe",
            766_717,
            "64bcee493d9243dab1e84093928014348738e31f3225e67558210e6b6cfb9cd6",
        ),
        (
            "scrcpy-server",
            733_930,
            "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536",
        ),
        (
            "AdbWinApi.dll",
            108_184,
            "c1d653030b4bde65d3e07e4d0b0979e17be56df1436cdd15528630f27808050d",
        ),
        (
            "AdbWinUsbApi.dll",
            73_368,
            "0710e894d9b40f71a670c13c694079d564c92c1279da382cfe4850983aaebe1b",
        ),
        (
            "SDL3.dll",
            5_384_859,
            "288aaf5b4f246bd84c276351867e3132cfcd9b0a9d25fb679c8d94b30cdf333e",
        ),
        (
            "avcodec-63.dll",
            8_685_568,
            "159928e3bbe7beaca046ccf831fdf44f1e5559c0e63417f007889a6bb2c5de88",
        ),
        (
            "avformat-63.dll",
            743_424,
            "4dbb0c1c8262f7ae45e7edc4866e26f53b358bf4fc7a0b971f15d1f2d7baf22f",
        ),
        (
            "avutil-61.dll",
            1_047_552,
            "52eb504ced0ea6d9e936d348df51c8aaeec1cae8fa4a7dba339fea87d7cce725",
        ),
        (
            "libusb-1.0.dll",
            227_005,
            "0c82e969c046d816507a2fe1e57253a334cb203bd6ea223194ad17c007154f32",
        ),
        (
            "swresample-7.dll",
            139_776,
            "7b57e891bf09c43422d79f98cf9d1830c4b1d48a251423ce5fb8c2048eb8fc1e",
        ),
    ],
};

#[derive(Clone, Debug)]
pub(super) struct Tools {
    pub scrcpy: PathBuf,
    pub adb: PathBuf,
    pub server: PathBuf,
}

fn data_dir() -> Result<PathBuf, String> {
    if !cfg!(target_arch = "x86_64") {
        return Err("Пакет подключения телефона доступен для Linux и Windows x86-64.".into());
    }

    fn absolute_env(name: &str) -> Option<PathBuf> {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    #[cfg(target_os = "linux")]
    let data = absolute_env("XDG_DATA_HOME")
        .or_else(|| absolute_env("HOME").map(|home| home.join(".local/share")));
    #[cfg(windows)]
    let data = absolute_env("LOCALAPPDATA");

    data.map(|dir| dir.join("TapShift").join("phone"))
        .ok_or_else(|| "Каталог данных текущего пользователя недоступен.".into())
}

fn signature_matches(path: &Path, size: u64, sha256: &str) -> io::Result<bool> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() != size {
        return Ok(false);
    }
    let file = File::open(path)?;
    let mut hash = Sha256::new();
    let count = io::copy(&mut file.take(size + 1), &mut hash)?;
    Ok(count == size && format!("{:x}", hash.finalize()) == sha256)
}

fn paths(root: &Path) -> Tools {
    Tools {
        adb: root.join(BUNDLE.adb),
        scrcpy: root.join(BUNDLE.scrcpy),
        server: root.join("scrcpy-server"),
    }
}

fn installed(path: &Path) -> Result<Tools, String> {
    if path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        && BUNDLE.files.iter().all(|(name, size, hash)| {
            signature_matches(&path.join(name), *size, hash).unwrap_or(false)
        })
    {
        let tools = paths(path);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            if [&tools.adb, &tools.scrcpy].iter().any(|file| {
                !fs::metadata(file).is_ok_and(|meta| meta.permissions().mode() & 0o100 != 0)
            }) {
                return Err("Пакет подключения телефона повреждён. Подготовьте его заново.".into());
            }
        }
        #[cfg(windows)]
        {
            // The executable directory precedes other DLL search directories. Use
            // only a complete vendor bundle without unrecognized local DLLs.
            let entries = path.read_dir().map_err(|error| error.to_string())?;
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                if entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
                    && !BUNDLE
                        .files
                        .iter()
                        .any(|(name, _, _)| entry.file_name() == *name)
                {
                    return Err("В пакете подключения телефона найдена посторонняя DLL.".into());
                }
            }
        }
        return Ok(tools);
    }
    Err("Пакет подключения телефона отсутствует или повреждён. Подготовьте его в TapShift.".into())
}

pub(super) fn find() -> Result<Tools, String> {
    installed(&data_dir()?.join(BUNDLE.directory))
}

fn command(program: &str) -> Result<Command, String> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;

        let system = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Каталог Windows недоступен.")?;
        let mut command = Command::new(system.join("System32").join(format!("{program}.exe")));
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = Command::new(program);

    command.stdin(Stdio::null());
    Ok(command)
}

fn run(cmd: &mut Command, name: &str) -> Result<(), String> {
    let output = cmd.output().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("Для подготовки подключения телефона требуется {name}.")
        } else {
            format!("Не удалось запустить {name}. {error}")
        }
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim().lines().next().unwrap_or_default();
    Err(format!("{name} завершился с ошибкой. {detail}"))
}

fn download(archive: &Path) -> Result<(), String> {
    let url = format!(
        "https://github.com/Genymobile/scrcpy/releases/download/{RELEASE}/{}",
        BUNDLE.archive
    );
    run(
        command("curl")?
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "10",
                "--retry",
                "2",
                "--retry-delay",
                "1",
                "--retry-max-time",
                "95",
                "--max-time",
                "40",
                "--max-filesize",
                &BUNDLE.size.to_string(),
            ])
            .arg("--output")
            .arg(archive)
            .arg(url),
        "curl",
    )
}

fn verify(archive: &Path) -> Result<(), String> {
    let valid = signature_matches(archive, BUNDLE.size, BUNDLE.sha256)
        .map_err(|error| format!("Не удалось прочитать пакет. {error}"))?;
    if valid {
        Ok(())
    } else {
        Err("Пакет scrcpy не прошёл проверку SHA-256. Повторите загрузку.".into())
    }
}

fn extract(archive: &Path, destination: &Path) -> Result<(), String> {
    let mut tar = command("tar")?;
    // Archive names and permissions come from a complete, verified upstream archive.
    // In particular, do not allow TAR_OPTIONS to change the extraction behavior.
    tar.env_remove("TAR_OPTIONS")
        .env_remove("GZIP")
        .args(["-xf"])
        .arg(archive)
        .arg("-C")
        .arg(destination);
    #[cfg(target_os = "linux")]
    tar.args(["--no-same-owner", "--no-same-permissions"]);
    run(&mut tar, "tar")
}

fn replacement(stage: &Path, installed_path: &Path, data: &Path) -> Result<(), String> {
    // A previous interrupted or damaged installation is kept until the new
    // directory has been promoted. Rename on the same filesystem is atomic.
    let backup = tempfile::tempdir_in(data)
        .map_err(|error| format!("Не удалось подготовить резервный каталог. {error}"))?;
    let previous = backup.path().join("previous");
    let replace = installed_path.symlink_metadata().is_ok();
    if replace {
        fs::rename(installed_path, &previous).map_err(|error| {
            format!("Не удалось заменить пакет подключения. Закройте scrcpy и повторите. {error}")
        })?;
    }
    if let Err(error) = fs::rename(stage, installed_path) {
        if replace && fs::rename(&previous, installed_path).is_err() {
            let saved = backup.keep().join("previous");
            return Err(format!(
                "Не удалось установить пакет. Прежняя копия сохранена в {}. {error}",
                saved.display()
            ));
        }
        return Err(format!("Не удалось установить пакет подключения. {error}"));
    }
    Ok(())
}

pub(super) fn prepare() -> Result<Tools, String> {
    let data = data_dir()?;
    let installed_path = data.join(BUNDLE.directory);
    if let Ok(tools) = installed(&installed_path) {
        return Ok(tools);
    }
    fs::create_dir_all(&data)
        .map_err(|error| format!("Не удалось открыть каталог подключения телефона. {error}"))?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join("prepare.lock"))
        .map_err(|error| format!("Не удалось подготовить блокировку установки. {error}"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("Подготовка пакета уже выполняется в другом окне TapShift.".into());
        }
        Err(TryLockError::Error(error)) => {
            return Err(format!("Не удалось заблокировать установку. {error}"));
        }
    }
    if let Ok(tools) = installed(&installed_path) {
        return Ok(tools);
    }

    let working = tempfile::tempdir_in(&data)
        .map_err(|error| format!("Не удалось создать временный каталог установки. {error}"))?;
    let archive = working.path().join(BUNDLE.archive);
    download(&archive)?;
    verify(&archive)?;
    extract(&archive, working.path())?;
    let stage = working.path().join(BUNDLE.directory);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        for program in [BUNDLE.adb, BUNDLE.scrcpy] {
            fs::set_permissions(stage.join(program), fs::Permissions::from_mode(0o700)).map_err(
                |error| format!("Не удалось установить права исполнения {program}. {error}"),
            )?;
        }
    }
    installed(&stage)?;
    replacement(&stage, &installed_path, &data)?;
    Ok(paths(&installed_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_rejects_same_length_tampering() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("archive");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        fs::write(&file, b"abc").unwrap();
        assert!(signature_matches(&file, 3, hash).unwrap());
        fs::write(&file, b"abd").unwrap();
        assert!(!signature_matches(&file, 3, hash).unwrap());
    }

    #[test]
    fn failed_promotion_restores_previous_copy() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let destination = root.join("installed");
        fs::write(&destination, b"previous").unwrap();
        assert!(replacement(&root.join("missing-stage"), &destination, root).is_err());
        assert_eq!(fs::read(destination).unwrap(), b"previous");
    }
}
