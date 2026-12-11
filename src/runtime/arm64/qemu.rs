//! Put TapShift's QEMU launcher beside the matching Guesthouse renderer and libraries.

use super::{clean_command, lifecycle, read_regular};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const QEMU: &str = "qemu-system-x86_64";
const RENDERER: &str = "virgl_render_server";
const LAUNCHER: &str = "tapshift-qemu";
const CACHE: &str = "qemu-cache";
const SELECTION: &str = "qemu-launcher";
const PACKAGE_PREFIX: &str = "guesthouse-";
const FIXED_REFRESH: &str = "fixed-refresh-120";
const FIXED_QEMU_SHA256: &str = include_str!("qemu-120.sha256");
const FIXED_GUESTHOUSE_SHA256: &str = include_str!("qemu-120-guesthouse.sha256");
const SCRIPT: &[u8] = include_bytes!("qemu.sh");

pub(super) fn select_for_start(profile: &Path, program: &Path) -> Result<PathBuf, String> {
    let path = launcher(profile_root(profile), program)?;
    let package = path
        .ancestors()
        .nth(2)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .expect("QEMU package key");
    let mut selected = tempfile::NamedTempFile::new_in(profile).map_err(storage)?;
    writeln!(selected, "{package}").map_err(storage)?;
    selected.as_file().sync_all().map_err(storage)?;
    selected
        .persist(profile.join(SELECTION))
        .map_err(|error| storage(error.error))?;
    Ok(path)
}

pub(super) fn selected(profile: &Path) -> Result<Option<PathBuf>, String> {
    let package = match read_regular(&profile.join(SELECTION), 96) {
        Ok(package) => package,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage(error)),
    };
    let package = package.trim();
    if !package
        .strip_prefix(PACKAGE_PREFIX)
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("Профиль Android 17 содержит повреждённый указатель QEMU.".into());
    }
    // Keep using this identity while the VM runs, even after Guesthouse updates.
    Ok(Some(
        profile_root(profile)
            .join(CACHE)
            .join(package)
            .join("build")
            .join(LAUNCHER),
    ))
}

fn profile_root(profile: &Path) -> &Path {
    profile
        .parent()
        .expect("profile directory inside data root")
}

pub(super) fn bundled(program: &Path) -> bool {
    let source = program.join("qemu/build");
    executable(&source.join(QEMU)) && executable(&source.join(RENDERER))
}

pub(super) fn launcher(root: &Path, program: &Path) -> Result<PathBuf, String> {
    let fixed = fixed_qemu()?;
    stage_launcher(root, &program.join("qemu/build"), fixed.as_deref())
}

pub(super) fn fixed_qemu() -> Result<Option<PathBuf>, String> {
    let app = env::current_exe().map_err(storage)?;
    let Some(prefix) = app.ancestors().nth(2) else {
        return Ok(None);
    };
    let package = prefix.join("lib/tapshift/qemu-120").join(QEMU);
    match package.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.mode() & 0o111 != 0 => Ok(Some(package)),
        Ok(_) => Err(format!(
            "Комплект QEMU для 120 Гц повреждён. {}",
            package.display()
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(storage(error)),
    }
}

fn verify_fixed_qemu(path: &Path) -> Result<(), String> {
    verify_digest(path, FIXED_QEMU_SHA256.trim())
}

pub(super) fn verify_fixed_companions(build: &Path) -> Result<(), String> {
    let libraries = fs::read_dir(build.join("lib"))
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(storage)?;
    for pair in FIXED_GUESTHOUSE_SHA256.lines() {
        let (expected, path) = pair.split_once("  ").expect("pinned Guesthouse checksums");
        verify_digest(&build.join(path), expected)?;
    }
    if libraries.len() + 1 == FIXED_GUESTHOUSE_SHA256.lines().count() {
        Ok(())
    } else {
        Err("Неожиданные библиотеки в комплекте Guesthouse для 120 Гц.".into())
    }
}

fn verify_digest(path: &Path, expected: &str) -> Result<(), String> {
    let mut digest = Sha256::new();
    if path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        && io::copy(&mut File::open(path).map_err(storage)?, &mut digest).is_ok()
        && format!("{:x}", digest.finalize()) == expected
    {
        Ok(())
    } else {
        Err(format!(
            "Файл среды для 120 Гц не прошёл проверку SHA-256. {}",
            path.display()
        ))
    }
}

fn stage_launcher(root: &Path, source: &Path, fixed: Option<&Path>) -> Result<PathBuf, String> {
    if !executable(&source.join(QEMU)) || !executable(&source.join(RENDERER)) {
        return Err(format!(
            "Установите официальный пакет Guesthouse со встроенными QEMU и virglrenderer. Не найдена поставка в {}.",
            source.display()
        ));
    }
    let source = source.canonicalize().map_err(storage)?;
    let key = package_key(&source, fixed.is_some()).map_err(storage)?;
    let cache = root.join(CACHE);
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&cache)
        .map_err(storage)?;
    private_directory(&cache)?;
    let target = cache.join(&key);
    if let Err(error) = target.symlink_metadata() {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(storage(error));
        }
        let stage = tempfile::Builder::new()
            .prefix(".qemu-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&cache)
            .map_err(storage)?;
        let build = stage.path().join("build");
        let copy = clean_command("cp")
            .args(["-a", "--reflink=auto", "--"])
            .args([&source, &build])
            .output()
            .map_err(storage)?;
        if !copy.status.success() {
            return Err(format!(
                "Не удалось подготовить копию QEMU. {}",
                String::from_utf8_lossy(&copy.stderr).trim()
            ));
        }
        if !build.symlink_metadata().is_ok_and(|meta| meta.is_dir())
            || package_key(&source, fixed.is_some()).map_err(storage)? != key
        {
            return Err("Guesthouse обновился во время подготовки QEMU. Повторите запуск.".into());
        }
        if let Some(fixed) = fixed {
            let qemu = build.join(QEMU);
            fs::remove_file(&qemu).map_err(storage)?;
            fs::copy(fixed, &qemu).map_err(storage)?;
            verify_fixed_qemu(&qemu)?;
            verify_fixed_companions(&build)?;
            File::create_new(build.join(FIXED_REFRESH)).map_err(storage)?;
        }
        check_pat_option(&build.join(QEMU))?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(build.join(LAUNCHER))
            .and_then(|mut file| file.write_all(SCRIPT))
            .map_err(storage)?;
        if let Err(error) = fs::rename(stage.path(), &target)
            && !target.is_dir()
        {
            return Err(storage(error));
        }
    }
    private_directory(&target)?;
    let build = target.join("build");
    let wrapper = build.join(LAUNCHER);
    let refresh_marker = build.join(FIXED_REFRESH).symlink_metadata();
    let correct_refresh = if fixed.is_some() {
        refresh_marker.is_ok_and(|meta| meta.is_file() && meta.len() == 0)
    } else {
        refresh_marker.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if !build.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        || !wrapper
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() == SCRIPT.len() as u64)
        || fs::read(&wrapper).as_deref().ok() != Some(SCRIPT)
        || !executable(&wrapper)
        || !executable(&build.join(QEMU))
        || !executable(&build.join(RENDERER))
        || !correct_refresh
    {
        return Err(format!(
            "Копия QEMU повреждена. Каталог {}.",
            target.display()
        ));
    }
    if fixed.is_some() {
        verify_fixed_qemu(&build.join(QEMU))?;
        verify_fixed_companions(&build)?;
    }
    Ok(wrapper)
}

pub(super) fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
}

fn storage(error: io::Error) -> String {
    format!("Не удалось подготовить QEMU для Android 17. {error}")
}

fn private_directory(path: &Path) -> Result<(), String> {
    let metadata = path.symlink_metadata().map_err(storage)?;
    if !metadata.is_dir() || metadata.uid() != lifecycle::uid()? || metadata.mode() & 0o077 != 0 {
        return Err(format!("QEMU нужен приватный каталог. {}.", path.display()));
    }
    Ok(())
}

fn package_key(source: &Path, fixed: bool) -> io::Result<String> {
    let source = source.canonicalize()?;
    let mut digest = Sha256::new();
    digest.update(source.as_os_str().as_encoded_bytes());
    digest.update(SCRIPT);
    if fixed {
        digest.update(FIXED_QEMU_SHA256);
    }
    record_package(&source, &source, &mut digest)?;
    Ok(format!("{PACKAGE_PREFIX}{:x}", digest.finalize()))
}

fn record_package(base: &Path, path: &Path, digest: &mut Sha256) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    for value in [
        meta.dev(),
        meta.ino(),
        u64::from(meta.mode()),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ] {
        digest.update(value.to_le_bytes());
    }
    if meta.is_dir() {
        let mut files = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        files.sort();
        for file in files {
            record_package(base, &file, digest)?;
        }
    } else if meta.is_symlink() {
        let link = path.read_link()?;
        if link.is_absolute() || !path.canonicalize()?.starts_with(base) {
            return Err(io::Error::other(
                "ссылка в комплекте QEMU ведёт за его пределы",
            ));
        }
        digest.update(link.as_os_str().as_encoded_bytes());
        digest.update([0]);
    } else if !meta.is_file() {
        return Err(io::Error::other("комплект QEMU содержит специальный файл"));
    }
    Ok(())
}

fn check_pat_option(qemu: &Path) -> Result<(), String> {
    // Both old and new QEMUs reject this command before creating a VM. A
    // supporting build recognizes the property and rejects the sentinel value.
    let output = clean_command("timeout")
        .args(["--signal=KILL", "5s"])
        .arg(qemu)
        .args([
            "-nodefaults",
            "-machine",
            "none",
            "-display",
            "none",
            "-accel",
            "kvm,honor-guest-pat=tapshift-probe",
        ])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .map_err(storage)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(1)
        && stderr.contains("Parameter 'honor-guest-pat' does not accept value 'tapshift-probe'")
    {
        Ok(())
    } else {
        Err(format!(
            "Встроенный QEMU не подтвердил поддержку honor-guest-pat. Нужен свежий пакет Guesthouse. {}",
            stderr.trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_program(path: &Path, script: &[u8]) {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(path)
            .unwrap()
            .write_all(script)
            .unwrap();
    }

    #[test]
    fn a_profile_keeps_its_running_qemu_identity() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile-Abc123");
        fs::create_dir(&profile).unwrap();
        assert_eq!(selected(&profile).unwrap(), None);

        let key = format!("{PACKAGE_PREFIX}{}", "a".repeat(64));
        fs::write(profile.join(SELECTION), &key).unwrap();
        let expected = root
            .path()
            .join(CACHE)
            .join(key)
            .join("build")
            .join(LAUNCHER);
        // Even after the executable is removed, Guesthouse checks this string in /proc.
        assert_eq!(selected(&profile).unwrap(), Some(expected));

        fs::write(profile.join(SELECTION), "../../usr/bin/qemu-system-x86_64").unwrap();
        assert!(selected(&profile).is_err());
    }

    #[test]
    fn stages_once_and_preserves_literal_qemu_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source with spaces");
        fs::create_dir(&source).unwrap();
        write_program(
            &source.join(QEMU),
            b"#!/bin/sh\ncase \"$*\" in *tapshift-probe*) echo \"Parameter 'honor-guest-pat' does not accept value 'tapshift-probe'\" >&2; exit 1 ;; esac\nprintf '%s\\n' \"$@\"",
        );
        write_program(&source.join(RENDERER), b"#!/bin/sh\n");
        let root = dir.path().join("data with spaces");
        let wrapper = stage_launcher(&root, &source, None).unwrap();
        assert_eq!(wrapper, stage_launcher(&root, &source, None).unwrap());
        let command = |args: &[&str]| {
            let output = std::process::Command::new(&wrapper)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(
            command(&[
                "-name",
                "a $(literal) value",
                "-machine",
                "q35,accel=kvm",
                "-display",
                "none"
            ]),
            "-name\na $(literal) value\n-machine\nq35\n-accel\nkvm,honor-guest-pat=auto\n-display\nnone\n"
        );
        assert_eq!(
            command(&[
                "-machine",
                "q35,accel=kvm",
                "-accel",
                "kvm,honor-guest-pat=on"
            ]),
            "-machine\nq35,accel=kvm\n-accel\nkvm,honor-guest-pat=on\n"
        );
        let marker = wrapper.parent().unwrap().join(FIXED_REFRESH);
        fs::File::create_new(&marker).unwrap();
        assert_eq!(
            command(&["-machine", "q35,accel=kvm"]),
            "-machine\nq35\n-accel\nkvm,honor-guest-pat=auto\n-global\nvirtio-vga-gl.xres=1920\n-global\nvirtio-vga-gl.yres=1080\n-global\nvirtio-vga-gl.fixed-refresh-rate=120000\n"
        );
        fs::remove_file(marker).unwrap();
        fs::write(source.join("new-package-file"), b"new release").unwrap();
        assert_ne!(wrapper, stage_launcher(&root, &source, None).unwrap());
        assert!(wrapper.is_file());
    }
}
