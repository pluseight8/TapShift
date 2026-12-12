//! Install the signed Linux Android runtime under TapShift's private data directory.

use super::{check_stopped_profiles, clean_command, download, lifecycle, qemu};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const INSTALLATION: &str = "guesthouse-0.19.1-fedora45-qemu-11.1.3";
const PROGRAM: &str = "usr/libexec/guesthouse";
const BIN: &str = "usr/bin";
const VM: &str = "usr/libexec/guesthouse/guesthouse-vm";
const DOWNLOAD_PART_BYTES: u64 = 8 * 1024 * 1024;
const EXECUTABLES: &[&str] = &[
    "usr/bin/qemu-img",
    VM,
    "usr/libexec/guesthouse/guesthouse-jail",
    "usr/libexec/guesthouse/guesthouse-task",
    "usr/libexec/guesthouse/guesthouse-screen",
    "usr/libexec/guesthouse/qemu/build/qemu-system-x86_64",
    "usr/libexec/guesthouse/qemu/build/virgl_render_server",
];
const REQUIRED_FILES: &[&str] = &[
    "usr/libexec/guesthouse/qemu/build/lib/libvirglrenderer.so.1",
    "usr/libexec/guesthouse/qemu/pc-bios/bios-256k.bin",
];

struct Rpm {
    name: &'static str,
    url: &'static str,
    bytes: u64,
    sha256: &'static str,
    key: &'static [u8],
    files: &'static [&'static str],
}

// Ruxn publishes its RPM and package signing key in its documented Linux
// repository. The digest is from the signed RPM repository metadata.
const GUESTHOUSE: Rpm = Rpm {
    name: "guesthouse",
    url: "https://pkg.ruxn.com/guesthouse/rpm/packages/guesthouse-0.19.1-1.x86_64.rpm",
    bytes: 179_588_695,
    sha256: "f237f11154657a778a693554ce9ec8d3ef83a6242a88f7b4f90dc82d56c8dc8e",
    // 80BE 19F3 1995 1103 52B8 75E2 2425 E7C4 1C3A CA45
    key: include_bytes!("bootstrap/ruxn.asc"),
    files: &[
        "./usr/libexec/guesthouse/guesthouse-vm",
        "./usr/libexec/guesthouse/guesthouse-jail",
        "./usr/libexec/guesthouse/guesthouse-task",
        "./usr/libexec/guesthouse/guesthouse-screen",
        "./usr/libexec/guesthouse/qemu/build/qemu-system-x86_64",
        "./usr/libexec/guesthouse/qemu/build/virgl_render_server",
        "./usr/libexec/guesthouse/qemu/build/lib/*",
        "./usr/libexec/guesthouse/qemu/pc-bios/*",
        "./usr/libexec/guesthouse/RELEASE",
        "./usr/libexec/guesthouse/LICENSE",
        "./usr/libexec/guesthouse/THIRD-PARTY.md",
        "./usr/libexec/guesthouse/LIBRARIES.txt",
    ],
};

// Use Koji's signed copy so the explicit version remains available after
// the Fedora updates mirror is rotated.
const QEMU_IMG: Rpm = Rpm {
    name: "qemu-img",
    url: "https://kojipkgs.fedoraproject.org/packages/qemu/11.1.3/1.fc45/data/signed/f577861e/x86_64/qemu-img-11.1.3-1.fc45.x86_64.rpm",
    bytes: 2_840_714,
    sha256: "271d9fb9dec409927aec5603373d22f0fe136f32d3ae590a09b3857ec56c7108",
    // 4F50 A611 4CD5 C697 6A7F 1179 655A 4B02 F577 861E
    key: include_bytes!("bootstrap/fedora-45.asc"),
    files: &["./usr/bin/qemu-img"],
};

pub(super) struct ManagedTools {
    pub(super) program: PathBuf,
    pub(super) bin: PathBuf,
}

pub(super) fn installed(root: &Path) -> Result<Option<ManagedTools>, String> {
    installation(root, true)
}

pub(super) fn installed_for_control(root: &Path) -> Result<Option<ManagedTools>, String> {
    installation(root, false)
}

fn installation(root: &Path, complete: bool) -> Result<Option<ManagedTools>, String> {
    let path = root.join(INSTALLATION);
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(storage(error)),
        Ok(_) => inspect(&path, complete).map(Some),
    }
}

fn private_installation(path: &Path) -> Result<u32, String> {
    let metadata = path.symlink_metadata().map_err(storage)?;
    if !metadata.is_dir() || metadata.uid() != lifecycle::uid()? || metadata.mode() & 0o077 != 0 {
        return Err(format!(
            "Комплект Android должен храниться в приватном каталоге {}.",
            path.display()
        ));
    }
    Ok(metadata.uid())
}

fn inspect(path: &Path, complete: bool) -> Result<ManagedTools, String> {
    let uid = private_installation(path)?;
    let path = path.canonicalize().map_err(storage)?;
    for (name, execute) in EXECUTABLES
        .iter()
        .map(|&name| (name, true))
        .chain(REQUIRED_FILES.iter().map(|&name| (name, false)))
    {
        if !complete && name != VM {
            continue;
        }
        let file = path.join(name);
        if !file.symlink_metadata().is_ok_and(|meta| {
            meta.is_file()
                && meta.uid() == uid
                && meta.len() != 0
                && meta.mode() & 0o6022 == 0
                && (!execute || meta.mode() & 0o111 != 0)
        }) || file.canonicalize().as_deref().ok() != Some(file.as_path())
        {
            return Err(format!(
                "В комплекте Android повреждён файл {}.",
                file.display()
            ));
        }
    }
    let program = path.join(PROGRAM);
    if complete && qemu::has_qemu_companion()? {
        qemu::verify_companion_libraries(&program.join("qemu/build"))?;
    }
    Ok(ManagedTools {
        program,
        bin: path.join(BIN),
    })
}

pub(super) fn install(root: &Path, host_runtime: &Path) -> Result<ManagedTools, String> {
    let target = root.join(INSTALLATION);
    let replacing = match installed(root) {
        Ok(Some(tools)) => return Ok(tools),
        Ok(None) => false,
        Err(_) => {
            private_installation(&target)?;
            check_stopped_profiles(host_runtime)?;
            true
        }
    };
    preflight()?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .map_err(storage)?;
    let metadata = root.symlink_metadata().map_err(storage)?;
    if !metadata.is_dir() || metadata.uid() != lifecycle::uid()? || metadata.mode() & 0o022 != 0 {
        return Err(format!(
            "Небезопасный каталог данных Android {}.",
            root.display()
        ));
    }
    let staging = tempfile::Builder::new()
        .prefix(".guesthouse-tools-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)
        .map_err(storage)?;
    let payload = staging.path().join("payload");
    DirBuilder::new()
        .mode(0o700)
        .create(&payload)
        .map_err(storage)?;
    for rpm in [&GUESTHOUSE, &QEMU_IMG] {
        let package = fetch(rpm, staging.path())?;
        verify_signature(rpm, &package, staging.path())?;
        extract(rpm, &package, &payload)?;
    }
    let tools = inspect(&payload, true)?;
    checked(
        bounded(tools.bin.join("qemu-img")).arg("--version"),
        "Проверка qemu-img",
    )?;
    checked(
        bounded(tools.program.join("guesthouse-vm")).arg("--help"),
        "Проверка Guesthouse",
    )?;
    if replacing {
        check_stopped_profiles(host_runtime)?;
        exchange(&payload, &target)?;
    } else if let Err(error) = fs::rename(&payload, &target) {
        return installed(root)?.ok_or_else(|| storage(error));
    }
    inspect(&target, true)
}

fn exchange(payload: &Path, target: &Path) -> Result<(), String> {
    private_installation(target)?;
    // Both paths are in the same private data directory. With --no-copy
    // GNU mv either atomically exchanges their directory entries or fails.
    checked(
        clean_command("mv")
            .args(["--exchange", "--no-copy", "-T", "--"])
            .args([payload, target]),
        "Замена повреждённого комплекта Android",
    )
}

fn supports_distribution(os_release: &str) -> bool {
    let read = |key| {
        os_release
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(name, value)| (name == key).then(|| value.trim().trim_matches('"')))
    };
    matches!(read("ID"), Some("bazzite" | "fedora")) && read("VERSION_ID") == Some("45")
}

fn preflight() -> Result<(), String> {
    let release = fs::read_to_string("/etc/os-release").map_err(storage)?;
    if !supports_distribution(&release) {
        return Err("Автоустановка Android доступна на Bazzite 45 и Fedora 45 x86-64. В другом дистрибутиве установите Guesthouse и qemu-img штатным способом.".into());
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .map_err(|error| {
            format!("Для Android 17 нужен доступ текущего пользователя к /dev/kvm. {error}")
        })?;
    for firmware in [
        "/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd",
        "/usr/share/edk2/ovmf/OVMF_VARS.fd",
    ] {
        File::open(firmware).map_err(|error| {
            format!("Для Android 17 нужен системный пакет edk2-ovmf. {firmware}. {error}")
        })?;
    }
    let paths = env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    for name in ["curl", "timeout", "rpmkeys", "rpm2cpio", "cpio"] {
        if !env::split_paths(&paths).any(|dir| {
            dir.join(name)
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
        }) {
            return Err(format!("Для автоустановки Android нужна команда {name}."));
        }
    }
    Ok(())
}

fn fetch(rpm: &Rpm, temporary: &Path) -> Result<PathBuf, String> {
    let package = temporary.join(format!("{}.rpm", rpm.name));
    let mut assembled = File::create_new(&package).map_err(storage)?;
    download::ranges(
        rpm.url,
        rpm.bytes,
        DOWNLOAD_PART_BYTES,
        Duration::from_secs(600),
        temporary,
        &mut assembled,
    )
    .map_err(|error| format!("Пакет {}. {error}", rpm.name))?;
    verify_digest(rpm, &package)?;
    Ok(package)
}

fn verify_digest(rpm: &Rpm, package: &Path) -> Result<(), String> {
    let mut file = File::open(package).map_err(storage)?;
    if file.metadata().map_err(storage)?.len() != rpm.bytes {
        return Err(format!("Неверный размер пакета {}.", rpm.name));
    }
    let mut digest = Sha256::new();
    let mut block = [0; 64 * 1024];
    loop {
        let size = file.read(&mut block).map_err(storage)?;
        if size == 0 {
            break;
        }
        digest.update(&block[..size]);
    }
    if format!("{:x}", digest.finalize()) != rpm.sha256 {
        return Err(format!(
            "SHA-256 пакета {} не совпадает с закреплённой версией.",
            rpm.name
        ));
    }
    Ok(())
}

fn verify_signature(rpm: &Rpm, package: &Path, temporary: &Path) -> Result<(), String> {
    let db = temporary.join(format!("{}-keys", rpm.name));
    fs::create_dir(&db).map_err(storage)?;
    let key = temporary.join(format!("{}.asc", rpm.name));
    fs::write(&key, rpm.key).map_err(storage)?;
    let keys = || {
        let mut command = bounded("rpmkeys");
        command.arg("--dbpath").arg(&db);
        command
    };
    checked(
        keys().arg("--import").arg(&key),
        &format!("Импорт ключа {}", rpm.name),
    )?;
    checked(
        keys()
            .args(["--define", "_pkgverify_level signature", "--checksig"])
            .arg(package),
        &format!("Проверка подписи {}", rpm.name),
    )
}

fn extract(rpm: &Rpm, package: &Path, payload: &Path) -> Result<(), String> {
    let mut pack = bounded("rpm2cpio")
        .arg(package)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(storage)?;
    let archive = pack.stdout.take().expect("piped RPM payload");
    let extracted = checked(
        bounded("cpio")
            .args([
                "--extract",
                "--make-directories",
                "--quiet",
                "--no-absolute-filenames",
                "--no-preserve-owner",
            ])
            .args(rpm.files)
            .current_dir(payload)
            .stdin(Stdio::from(archive)),
        &format!("Распаковка {}", rpm.name),
    );
    let packed = pack.wait_with_output().map_err(storage)?;
    extracted?;
    outcome(packed, "Чтение содержимого RPM")
}

fn bounded(name: impl AsRef<OsStr>) -> Command {
    let mut command = clean_command("timeout");
    command.args(["--kill-after=3s", "90s"]).arg(name);
    command
}

fn checked(command: &mut Command, action: &str) -> Result<(), String> {
    outcome(command.output().map_err(storage)?, action)
}

fn outcome(output: std::process::Output, action: &str) -> Result<(), String> {
    if output.status.success() {
        return Ok(());
    }
    let detail = [&output.stderr, &output.stdout]
        .into_iter()
        .find(|line| !line.is_empty());
    let text = detail.map(|line| String::from_utf8_lossy(line));
    let text = text.as_deref().unwrap_or("").trim();
    let text: String = text.chars().take(400).collect();
    Err(format!("{action}. {}. {text}", output.status))
}

fn storage(error: io::Error) -> String {
    format!("Не удалось подготовить локальный комплект Android. {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_compatible_fedora_archives() {
        assert!(supports_distribution(
            "ID=bazzite\nID_LIKE=fedora\nVERSION_ID=45"
        ));
        assert!(supports_distribution("ID=fedora\nVERSION_ID=\"45\""));
        assert!(!supports_distribution("ID=fedora\nVERSION_ID=44"));
        assert!(!supports_distribution("ID=ubuntu\nVERSION_ID=45"));
    }

    #[test]
    fn missing_or_incomplete_installation_is_never_used() {
        let root = tempfile::tempdir().unwrap();
        let installation = root.path().join(INSTALLATION);
        assert!(installed(root.path()).unwrap().is_none());
        DirBuilder::new().mode(0o700).create(&installation).unwrap();
        assert!(installed(root.path()).is_err());
        assert!(installed_for_control(root.path()).is_err());

        let vm = installation.join(VM);
        fs::create_dir_all(vm.parent().unwrap()).unwrap();
        fs::write(&vm, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(vm, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(installed(root.path()).is_err());
        assert!(installed_for_control(root.path()).unwrap().is_some());
    }

    #[test]
    fn rejects_a_changed_or_truncated_download() {
        let rpm = Rpm {
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ..QEMU_IMG
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("package");
        fs::write(&path, "abc").unwrap();
        verify_digest(&rpm, &path).unwrap();
        fs::write(&path, "abd").unwrap();
        assert!(verify_digest(&rpm, &path).unwrap_err().contains("SHA-256"));
        fs::write(&path, "ab").unwrap();
        assert!(verify_digest(&rpm, &path).unwrap_err().contains("размер"));
    }
}
