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
const VIRGL: &str = "libvirglrenderer.so.1";
const VIRGL_PATH: &str = "lib/libvirglrenderer.so.1";
const LAUNCHER: &str = "tapshift-qemu";
const CACHE: &str = "qemu-cache";
const SELECTION: &str = "qemu-launcher";
const PACKAGE_PREFIX: &str = "guesthouse-";
const BUILD_STAMP: &str = "build-stamp";
const FIXED_REFRESH: &str = "fixed-refresh-120";
const QEMU_SHA256: &str = include_str!("qemu-120.sha256");
const FIXED_GUESTHOUSE_SHA256: &str = include_str!("qemu-120-guesthouse.sha256");
const VIRGL_SHA256: &str = include_str!("virglrenderer.sha256");

pub(super) fn select_for_start(
    profile: &Path,
    program: &Path,
    secure: bool,
) -> Result<PathBuf, String> {
    let path = launcher_for_mode(profile_root(profile), program, secure)?;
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
    if !valid_package_key(package) {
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

fn valid_package_key(package: &str) -> bool {
    package
        .strip_prefix(PACKAGE_PREFIX)
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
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
    launcher_for_mode(root, program, false)
}

pub(super) fn launcher_for_mode(
    root: &Path,
    program: &Path,
    secure: bool,
) -> Result<PathBuf, String> {
    let companion = qemu_companion()?;
    let source = program.join("qemu/build");
    let mut virgl = app_companion("renderer", VIRGL)?;
    if virgl.is_some() && verify_companion_libraries(&source).is_err() {
        virgl = None;
    }
    stage_launcher(root, &source, companion, virgl.as_deref(), secure)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Profile,
    Hz120,
}

fn qemu_companion() -> Result<Option<(PathBuf, Refresh)>, String> {
    let normal = app_companion("qemu", QEMU)?;
    let fast = app_companion("qemu-120", QEMU)?;
    match (normal, fast) {
        (None, None) => Ok(None),
        (Some(path), None) => Ok(Some((path, Refresh::Profile))),
        (None, Some(path)) => Ok(Some((path, Refresh::Hz120))),
        (Some(_), Some(_)) => Err("В сборке TapShift найдено две конфигурации QEMU.".into()),
    }
}

pub(super) fn has_qemu_companion() -> Result<bool, String> {
    Ok(qemu_companion()?.is_some())
}

fn app_companion(directory: &str, name: &str) -> Result<Option<PathBuf>, String> {
    let app = env::current_exe().map_err(storage)?;
    let Some(prefix) = app.ancestors().nth(2) else {
        return Ok(None);
    };
    let package = prefix.join("lib/tapshift").join(directory).join(name);
    match package.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.mode() & 0o111 != 0 => Ok(Some(package)),
        Ok(_) => Err(format!(
            "Компонент среды Android повреждён. {}",
            package.display()
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(storage(error)),
    }
}

fn verify_qemu_companion(path: &Path) -> Result<(), String> {
    verify_digest(path, QEMU_SHA256.trim())
}

pub(super) fn verify_companion_libraries(build: &Path) -> Result<(), String> {
    verify_libraries(build, false)
}

fn verify_libraries(build: &Path, patched_virgl: bool) -> Result<(), String> {
    let libraries = fs::read_dir(build.join("lib"))
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(storage)?;
    for pair in FIXED_GUESTHOUSE_SHA256.lines() {
        let (expected, path) = pair.split_once("  ").expect("pinned Guesthouse checksums");
        let expected = if patched_virgl && path == VIRGL_PATH {
            VIRGL_SHA256.trim()
        } else {
            expected
        };
        verify_digest(&build.join(path), expected)?;
    }
    if libraries.len() + 1 == FIXED_GUESTHOUSE_SHA256.lines().count() {
        Ok(())
    } else {
        Err("Библиотеки Guesthouse несовместимы со встроенным QEMU.".into())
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
            "Файл среды Android не прошёл проверку SHA-256. {}",
            path.display()
        ))
    }
}

fn stage_launcher(
    root: &Path,
    source: &Path,
    companion: Option<(PathBuf, Refresh)>,
    virgl: Option<&Path>,
    secure: bool,
) -> Result<PathBuf, String> {
    if !executable(&source.join(QEMU)) || !executable(&source.join(RENDERER)) {
        return Err(format!(
            "Установите официальный пакет Guesthouse со встроенными QEMU и virglrenderer. Не найдена поставка в {}.",
            source.display()
        ));
    }
    let source = source.canonicalize().map_err(storage)?;
    let refresh = companion.as_ref().map(|(_, mode)| *mode);
    let patched_virgl = virgl.is_some();
    if let Some(virgl) = virgl {
        verify_digest(virgl, VIRGL_SHA256.trim())?;
    }
    // Bind the boot mode to the verified launcher itself. A missing sidecar
    // in the Guesthouse jail must never turn a protected launch into a plain one.
    let script = format!(
        "#!/bin/bash\nreadonly secure={}\n{}",
        u8::from(secure),
        include_str!("qemu.sh")
    );
    let script = script.as_bytes();
    let key = package_key(&source, refresh, patched_virgl, script).map_err(storage)?;
    let cache = root.join(CACHE);
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&cache)
        .map_err(storage)?;
    private_directory(&cache)?;
    let pointer = cache.join(format!("{key}.replacement"));
    if let Ok(replacement) = read_regular(&pointer, 96)
        && valid_package_key(replacement.trim())
        && let Ok(wrapper) = cached_launcher(
            &cache.join(replacement.trim()),
            &key,
            refresh,
            patched_virgl,
            script,
        )
    {
        return Ok(wrapper);
    }
    let original = cache.join(&key);
    let replacing = match original.symlink_metadata() {
        Ok(_) => match cached_launcher(&original, &key, refresh, patched_virgl, script) {
            Ok(wrapper) => return Ok(wrapper),
            Err(_) => true,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(storage(error)),
    };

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
        || package_key(&source, refresh, patched_virgl, script).map_err(storage)? != key
    {
        return Err("Guesthouse обновился во время подготовки QEMU. Повторите запуск.".into());
    }
    if let Some((binary, mode)) = companion {
        let qemu = build.join(QEMU);
        fs::remove_file(&qemu).map_err(storage)?;
        fs::copy(binary, &qemu).map_err(storage)?;
        if mode == Refresh::Hz120 {
            File::create_new(build.join(FIXED_REFRESH)).map_err(storage)?;
        }
    }
    if let Some(virgl) = virgl {
        let target = build.join(VIRGL_PATH);
        fs::remove_file(&target).map_err(storage)?;
        fs::copy(virgl, target).map_err(storage)?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(build.join(LAUNCHER))
        .and_then(|mut file| file.write_all(script))
        .map_err(storage)?;
    fs::write(stage.path().join(BUILD_STAMP), build_stamp(&build, &key)?).map_err(storage)?;
    cached_launcher(stage.path(), &key, refresh, patched_virgl, script)?;
    check_pat_option(&build.join(QEMU))?;

    // Guesthouse uses the original launcher path to find running VMs. Publish
    // a new path and retain each old directory, even across login sessions.
    let target = if replacing {
        let mut digest = Sha256::new();
        digest.update(&key);
        digest.update(
            stage
                .path()
                .file_name()
                .expect("temporary name")
                .as_encoded_bytes(),
        );
        cache.join(format!("{PACKAGE_PREFIX}{:x}", digest.finalize()))
    } else {
        original
    };
    fs::rename(stage.path(), &target).map_err(storage)?;
    if replacing {
        let mut next = tempfile::NamedTempFile::new_in(&cache).map_err(storage)?;
        let package = target
            .file_name()
            .and_then(|name| name.to_str())
            .expect("QEMU package key");
        writeln!(next, "{package}").map_err(storage)?;
        next.as_file().sync_all().map_err(storage)?;
        next.persist(pointer)
            .map_err(|error| storage(error.error))?;
    }
    File::open(&cache)
        .and_then(|directory| directory.sync_all())
        .map_err(storage)?;
    Ok(target.join("build").join(LAUNCHER))
}

fn cached_launcher(
    target: &Path,
    key: &str,
    refresh: Option<Refresh>,
    patched_virgl: bool,
    script: &[u8],
) -> Result<PathBuf, String> {
    private_directory(target)?;
    let build = target.join("build");
    let wrapper = build.join(LAUNCHER);
    let refresh_marker = build.join(FIXED_REFRESH).symlink_metadata();
    let correct_refresh = if refresh == Some(Refresh::Hz120) {
        refresh_marker.is_ok_and(|meta| meta.is_file() && meta.len() == 0)
    } else {
        refresh_marker.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if !build.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        || !wrapper
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() == script.len() as u64)
        || fs::read(&wrapper).as_deref().ok() != Some(script)
        || !executable(&wrapper)
        || !executable(&build.join(QEMU))
        || !executable(&build.join(RENDERER))
        || !correct_refresh
        || read_regular(&target.join(BUILD_STAMP), 64).map_err(storage)?
            != build_stamp(&build, key)?
    {
        return Err(format!(
            "Копия QEMU повреждена. Каталог {}.",
            target.display()
        ));
    }
    if refresh.is_some() {
        verify_qemu_companion(&build.join(QEMU))?;
        verify_libraries(&build, patched_virgl)?;
    } else if patched_virgl {
        verify_digest(&build.join(VIRGL_PATH), VIRGL_SHA256.trim())?;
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

fn package_key(
    source: &Path,
    refresh: Option<Refresh>,
    patched_virgl: bool,
    script: &[u8],
) -> io::Result<String> {
    let source = source.canonicalize()?;
    let mut digest = Sha256::new();
    digest.update(source.as_os_str().as_encoded_bytes());
    digest.update(BUILD_STAMP);
    digest.update(script);
    if let Some(refresh) = refresh {
        digest.update(QEMU_SHA256);
        digest.update([u8::from(refresh == Refresh::Hz120)]);
    }
    if patched_virgl {
        digest.update(VIRGL_SHA256);
    }
    record_package(&source, &source, &mut digest)?;
    Ok(format!("{PACKAGE_PREFIX}{:x}", digest.finalize()))
}

fn build_stamp(build: &Path, key: &str) -> Result<String, String> {
    let mut digest = Sha256::new();
    digest.update(key);
    record_package(build, build, &mut digest).map_err(storage)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn record_package(base: &Path, path: &Path, digest: &mut Sha256) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    let relative = path.strip_prefix(base).expect("path inside QEMU build");
    digest.update(relative.as_os_str().as_encoded_bytes());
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
    fn shared_qemu_binary_keeps_profile_and_fixed_refresh_caches_separate() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path();
        write_input_package(source);
        let key = |mode| package_key(source, mode, true, b"launcher").unwrap();
        assert_ne!(key(None), key(Some(Refresh::Profile)));
        assert_ne!(key(None), key(Some(Refresh::Hz120)));
        assert_ne!(key(Some(Refresh::Profile)), key(Some(Refresh::Hz120)));
    }

    fn write_input_package(source: &Path) {
        fs::create_dir_all(source).unwrap();
        write_program(
            &source.join(QEMU),
            br#"#!/bin/sh
case "$*" in
    *tapshift-probe*) echo "Parameter 'honor-guest-pat' does not accept value 'tapshift-probe'" >&2; exit 1 ;;
    *show-renderer*) printf %s "$RENDER_SERVER_EXEC_PATH" ;;
    *) printf '%s\n' "$@" ;;
esac
"#,
        );
        write_program(&source.join(RENDERER), b"#!/bin/sh\n");
    }

    #[test]
    fn venus_uses_the_staged_server_even_after_environment_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("input");
        let root = dir.path().join("data with spaces");
        write_input_package(&source);
        let launcher = stage_launcher(&root, &source, None, None, false).unwrap();
        let server = launcher.with_file_name(RENDERER);
        let mut command = std::process::Command::new(&launcher);
        command.args([
            "-name",
            "show-renderer",
            "-device",
            "virtconsole,chardev=android-shell",
        ]);
        for inherited in [None, Some("/not/the/package")] {
            command.env_remove("RENDER_SERVER_EXEC_PATH");
            if let Some(path) = inherited {
                command.env("RENDER_SERVER_EXEC_PATH", path);
            }
            let result = command.output().unwrap();
            assert!(result.status.success());
            assert_eq!(result.stdout, server.as_os_str().as_encoded_bytes());
        }
        fs::remove_file(server).unwrap();
        let missing = command.output().unwrap();
        assert!(!missing.status.success());
        assert!(String::from_utf8_lossy(&missing.stderr).contains(RENDERER));
    }

    #[test]
    fn refuses_an_invalid_bundled_renderer_before_writing_the_qemu_cache() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("guesthouse");
        let root = dir.path().join("data");
        let renderer = dir.path().join(VIRGL);
        write_input_package(&source);
        fs::write(&renderer, b"unexpected renderer contents").unwrap();

        let error = stage_launcher(&root, &source, None, Some(&renderer), false).unwrap_err();

        assert!(error.contains("SHA-256"));
        assert!(!root.join(CACHE).exists());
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
        write_input_package(&source);
        let root = dir.path().join("data with spaces");
        let wrapper = stage_launcher(&root, &source, None, None, false).unwrap();
        assert_eq!(
            wrapper,
            stage_launcher(&root, &source, None, None, false).unwrap()
        );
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
                "kvm,honor-guest-pat=on",
                "-device",
                "virtio-sound-pci,audiodev=sound,streams=2",
            ]),
            concat!(
                "-machine\nq35,accel=kvm\n-accel\nkvm,honor-guest-pat=on\n",
                "-device\nvirtio-sound-pci,audiodev=sound,streams=2\n",
            )
        );
        assert_eq!(
            command(&[
                "-machine",
                "q35,accel=kvm",
                "-nic",
                "user,model=virtio-net-pci,host-loopback=off",
                "-device",
                "virtio-blk-pci,drive=vda",
                "-device",
                "virtio-blk-pci,drive=vdb",
                "-vga",
                "virtio",
                "-device",
                "virtconsole,chardev=android-shell",
                "-audiodev",
                "pipewire,id=sound",
                "-device",
                "virtio-sound-pci,audiodev=sound,streams=2",
                "-device",
                "usb-tablet,bus=xhci.0",
            ]),
            concat!(
                "-device\nvirtio-vga-gl,id=tapshift-display\n",
                "-machine\nq35\n-accel\nkvm,honor-guest-pat=auto\n",
                "-nic\nuser,model=virtio-net-pci,host-loopback=off\n",
                "-device\nvirtio-blk-pci,drive=vda\n",
                "-device\nvirtio-blk-pci,drive=vdb\n",
                "-vga\nnone\n",
                "-device\nvirtconsole,chardev=android-shell\n",
                "-audiodev\npipewire,id=sound\n",
                "-device\nvirtio-sound-pci,audiodev=sound,streams=1\n",
                "-device\nusb-tablet,bus=xhci.0\n",
                "-device\nvirtio-multitouch-pci,id=tapshift-touch,display=tapshift-display,head=0\n",
            )
        );
        let marker = wrapper.parent().unwrap().join(FIXED_REFRESH);
        fs::File::create_new(&marker).unwrap();
        assert_eq!(
            command(&["-machine", "q35,accel=kvm"]),
            "-machine\nq35\n-accel\nkvm,honor-guest-pat=auto\n-global\nvirtio-vga-gl.xres=1920\n-global\nvirtio-vga-gl.yres=1080\n-global\nvirtio-vga-gl.fixed-refresh-rate=120000\n"
        );
        fs::remove_file(marker).unwrap();
        fs::write(source.join("new-package-file"), b"new release").unwrap();
        assert_ne!(
            wrapper,
            stage_launcher(&root, &source, None, None, false).unwrap()
        );
        assert!(wrapper.is_file());
    }

    #[test]
    fn secure_launcher_requires_guesthouse_android_and_both_flash_drives() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let root = dir.path().join("data");
        write_input_package(&source);
        let plain = stage_launcher(&root, &source, None, None, false).unwrap();
        let secure = stage_launcher(&root, &source, None, None, true).unwrap();
        assert_ne!(plain, secure);
        assert_eq!(
            stage_launcher(&root, &source, None, None, true).unwrap(),
            secure
        );
        let launch = |wrapper: &Path, args: &[&str]| {
            std::process::Command::new(wrapper)
                .args(args)
                .output()
                .unwrap()
        };
        let args = [
            "-machine",
            "q35,accel=kvm",
            "-drive",
            "if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd",
            "-drive",
            "if=pflash,format=raw,unit=1,file=/data/path with,,comma/OVMF_VARS.fd",
            "-device",
            "virtconsole,chardev=android-shell",
        ];
        let output = launch(&secure, &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let line = String::from_utf8(output.stdout).unwrap();
        assert!(line.starts_with("-machine\nq35,smm=on\n-accel\nkvm,honor-guest-pat=auto\n"));
        assert!(line.contains(args[5]));
        assert!(line.ends_with(
            "-action\nreboot=shutdown\n-global\ndriver=cfi.pflash01,property=secure,value=on\n"
        ));
        let ordinary = launch(&plain, &args);
        assert!(ordinary.status.success());
        let line = String::from_utf8(ordinary.stdout).unwrap();
        assert!(!line.contains("smm=on"));
        assert!(!line.contains("reboot=shutdown"));

        for invalid in [
            args[..6].to_vec(), // missing Android console
            [&args[..2], &args[4..]].concat(),
            [&args[..4], &args[6..]].concat(),
            [&args[..], &args[..2]].concat(),
            [&args[..], &args[4..6]].concat(),
            [&args[..], &["-accel", "tcg"]].concat(),
            [&args[..], &["-global", "cfi.pflash01.secure=off"]].concat(),
            [
                &args[..4],
                &[
                    "-drive",
                    "if=pflash,format=raw,unit=1,file=/data,other=/OVMF_VARS.fd",
                ],
                &args[6..],
            ]
            .concat(),
        ] {
            let output = launch(&secure, &invalid);
            assert!(
                !output.status.success() && output.stdout.is_empty(),
                "{invalid:?}"
            );
        }
        let probe = [
            "-nodefaults",
            "-machine",
            "none",
            "-display",
            "none",
            "-netdev",
            "user,id=probe,host-loopback=ask",
        ];
        for args in [&probe[..], &["-device", "help"], &["--version"]] {
            let output = launch(&secure, args);
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                args.join("\n") + "\n"
            );
        }
    }

    #[test]
    fn repairs_a_damaged_copy_without_changing_a_profiles_qemu_path() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("guesthouse");
        let source = program.join("qemu/build");
        write_input_package(&source);
        fs::write(source.join("library"), b"original bytes").unwrap();
        let root = dir.path().join("data");
        let profile = root.join("profile-Abc123");
        fs::create_dir_all(&profile).unwrap();
        let previous = select_for_start(&profile, &program, false).unwrap();
        let damaged = previous.with_file_name("library");
        fs::write(&damaged, b"modified bytes").unwrap();

        let repaired = launcher(&root, &program).unwrap();
        assert_ne!(previous, repaired);
        assert_eq!(fs::read(&damaged).unwrap(), b"modified bytes");
        assert_eq!(
            fs::read(repaired.with_file_name("library")).unwrap(),
            b"original bytes"
        );
        assert_eq!(selected(&profile).unwrap(), Some(previous.clone()));
        assert_eq!(launcher(&root, &program).unwrap(), repaired);

        fs::remove_file(repaired.with_file_name("library")).unwrap();
        let again = launcher(&root, &program).unwrap();
        assert_ne!(again, repaired);
        assert_ne!(again, previous);
        assert_eq!(selected(&profile).unwrap(), Some(previous));
        assert_eq!(select_for_start(&profile, &program, false).unwrap(), again);
        assert_eq!(selected(&profile).unwrap(), Some(again));
    }
}
