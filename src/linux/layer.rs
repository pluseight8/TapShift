//! Build a fresh read-only system layer from the administrator's local files.
//! Only the signed-off manifest supplies filenames. Nothing in the input is
//! executed. A failing transaction never replaces an existing Android tree.
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{self as fd, CWD, Dir, Mode, OFlags, RenameFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

const PIN: &str = "c15b6b73b8d1bb2223ac44537cad29e913d9971830f35b3a76170ee9b177f171";
const SYSTEM: &str = "be76fbdf8407c5e827a034059daf31f3b847bad296ef8369e9d00278831941f6";
const VENDOR: &str = "c49c75c0e703bac7f1495e6db0e9232390a6539b3d732999dd601c63cb01bdd3";
const SUMS: &str = "SHA256SUMS";
const LIMIT: u64 = 12 * 1024 * 1024;

const CONFIG: &str = r#"[waydroid]
auto_adb = False
mount_overlays = True

[properties]
ro.dalvik.vm.native.bridge = libberberis_arm64.so
ro.dalvik.vm.isa.arm64 = x86_64
ro.enable.native.bridge.exec = 0
ro.enable.native.bridge.exec64 = 0
ro.berberis.flags = android-mmap-noreserve
ro.product.cpu.abilist64 = x86_64,arm64-v8a
ro.product.cpu.abilist32 = x86
ro.product.cpu.abilist = x86_64,arm64-v8a,x86
"#;

fn directory(path: &Path) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(fd::openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?.into())
}

fn input(parent: &File, relative: &Path, dir: bool) -> Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
    if dir {
        flags |= OFlags::DIRECTORY;
    }
    let file: File = fd::openat2(
        parent,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into();
    ensure!(dir || file.metadata()?.is_file(), "Ожидался обычный файл.");
    Ok(file)
}

fn verify(mut file: File, length: u64, hash: &str, mut out: impl Write) -> Result<()> {
    ensure!(
        file.metadata()?.len() == length,
        "Размер файла отличается от ожидаемого."
    );
    let mut remaining = length;
    let mut digest = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(n as u64)
            .context("Во время проверки файл вырос.")?;
        digest.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    ensure!(
        remaining == 0 && format!("{:x}", digest.finalize()) == hash,
        "Контрольная сумма не совпадает."
    );
    Ok(())
}

fn make_dir(path: &Path, mode: u32) -> Result<()> {
    fs::create_dir(path)?;
    fs::set_permissions(path, Permissions::from_mode(mode))?;
    Ok(())
}

fn write_once(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.set_permissions(Permissions::from_mode(0o644))?;
    file.sync_all()?;
    Ok(())
}

fn entries(manifest: &str) -> Result<Vec<(&Path, &str)>> {
    let mut list = Vec::new();
    let mut names = BTreeSet::new();
    for line in manifest.lines() {
        let (hash, name) = line
            .split_once("  ")
            .context("Неверная запись SHA256SUMS.")?;
        let relative = Path::new(name);
        ensure!(
            hash.len() == 64
                && hash.bytes().all(|c| c.is_ascii_hexdigit())
                && names.insert(name)
                && !name.is_empty()
                && relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
                && (name.starts_with("system/")
                    || matches!(
                        name,
                        "NOTICE" | "NOTICE.teto" | "LICENSE.art" | "LICENSE.teto"
                    )),
            "Неверное имя или хеш в SHA256SUMS."
        );
        list.push((relative, hash));
    }
    Ok(list)
}

fn check_directory(source: &File, relative: &Path, expected: &BTreeSet<PathBuf>) -> Result<()> {
    let here = input(source, relative, true)?;
    for item in Dir::read_from(&here)? {
        let item = item?;
        let name = item.file_name().to_str()?;
        if !matches!(name, "." | "..") {
            let path = if relative == Path::new(".") {
                PathBuf::from(name)
            } else {
                relative.join(name)
            };
            ensure!(
                expected.contains(&path),
                "В системном слое есть посторонние файлы."
            );
        }
    }
    Ok(())
}

fn unpack(source: &File, root: &Path, pin: &str) -> Result<()> {
    let manifest = input(source, Path::new(SUMS), false)?;
    let len = manifest.metadata()?.len();
    ensure!(len <= 8192, "Завышен размер SHA256SUMS.");
    let mut bytes = Vec::new();
    verify(manifest, len, pin, &mut bytes).context("Неподдерживаемая версия слоя ARM64.")?;
    let list = entries(std::str::from_utf8(&bytes)?)?;
    let overlay = root.join("overlay");
    let notice = root.join("notice");
    make_dir(&overlay, 0o755)?;
    make_dir(&overlay.join("vendor"), 0o755)?;
    make_dir(&notice, 0o755)?;
    write_once(&notice.join(SUMS), &bytes)?;

    let mut dirs = BTreeSet::new();
    let mut all = BTreeSet::from([PathBuf::from(SUMS)]);
    for &(path, _) in &list {
        all.insert(path.to_owned());
        for dir in path
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            dirs.insert(dir);
            all.insert(dir.to_owned());
        }
    }
    for &dir in &dirs {
        let mode = if dir == Path::new("system/bin") {
            0o751
        } else {
            0o755
        };
        make_dir(&overlay.join(dir), mode)?;
        check_directory(source, dir, &all)?;
    }
    check_directory(source, Path::new("."), &all)?;
    for (path, hash) in list {
        let dest = if path.starts_with("system") {
            overlay.join(path)
        } else {
            notice.join(path)
        };
        let origin = input(source, path, false)?;
        let len = origin.metadata()?.len();
        ensure!(len <= LIMIT, "Файл ARM64 превышает допустимый размер.");
        let mut file = File::create_new(dest)?;
        verify(origin, len, hash, &mut file)
            .with_context(|| format!("Проверка {} не пройдена.", path.display()))?;
        let mode = if matches!(
            path.to_str(),
            Some("system/bin/arm64/app_process64" | "system/bin/arm64/linker64")
        ) {
            0o755
        } else {
            0o644
        };
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
    }
    for dir in dirs.iter().rev() {
        directory(&overlay.join(dir))?.sync_all()?;
    }
    directory(&overlay)?.sync_all()?;
    directory(&notice)?.sync_all()?;
    Ok(())
}

fn only_virtio() -> bool {
    let Ok(nodes) = fs::read_dir("/sys/class/drm") else {
        return false;
    };
    let mut render = nodes
        .filter_map(Result::ok)
        .filter(|n| n.file_name().as_encoded_bytes().starts_with(b"renderD"));
    let Some(node) = render.next() else {
        return false;
    };
    render.next().is_none()
        && fs::read_to_string(node.path().join("device/uevent")).is_ok_and(|info| {
            info.lines().any(|s| s == "DRIVER=virtio-pci")
                && info.lines().any(|s| s == "PCI_ID=1AF4:1050")
        })
}

fn transaction(destination: &Path, stage: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    ensure!(
        destination.is_absolute() && destination.file_name().is_some(),
        "Укажите абсолютный путь нового каталога."
    );
    let parent = destination
        .parent()
        .context("Нет родительского каталога.")?;
    let handle = directory(parent)?;
    let meta = handle.metadata()?;
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0,
        "Для подготовки нужен собственный защищённый каталог."
    );
    ensure!(
        !destination.try_exists()?,
        "Каталог назначения уже существует."
    );
    let tmp = tempfile::Builder::new()
        .prefix(".tapshift-")
        .tempdir_in(parent)?;
    stage(tmp.path())?;
    directory(tmp.path())?.sync_all()?;
    let name = tmp.path().file_name().context("Неверный временный путь.")?;
    fd::renameat_with(
        &handle,
        name,
        &handle,
        destination.file_name().unwrap(),
        RenameFlags::NOREPLACE,
    )?;
    let _ = tmp.keep();
    handle.sync_all()?;
    Ok(())
}

pub(super) fn prepare(images: &Path, layer: &Path, destination: &Path) -> Result<()> {
    #[cfg(target_arch = "x86_64")]
    let supported =
        std::is_x86_feature_detected!("sse4.2") && std::is_x86_feature_detected!("cmpxchg16b");
    #[cfg(not(target_arch = "x86_64"))]
    let supported = false;
    ensure!(
        supported,
        "Слой ARM64 требует x86-64 с SSE4.2 и CMPXCHG16B."
    );
    ensure!(
        images.is_absolute() && layer.is_absolute(),
        "Пути к образам и слою должны быть абсолютными."
    );
    let source = directory(layer)?;
    let images_dir = directory(images)?;
    let target = destination
        .parent()
        .context("Укажите новый каталог подготовки.")?
        .canonicalize()?;
    for protected in [
        images,
        layer,
        Path::new("/var/lib/waydroid"),
        Path::new("/var/lib/tapshift-a13/layer"),
    ] {
        if target.starts_with(
            protected
                .canonicalize()
                .unwrap_or_else(|_| protected.to_owned()),
        ) {
            bail!("Для подготовки нужен отдельный каталог.");
        }
    }
    transaction(destination, |work| {
        for (name, len, pin) in [
            ("system.img", 2_582_528_000, SYSTEM),
            ("vendor.img", 562_388_992, VENDOR),
        ] {
            verify(
                input(&images_dir, Path::new(name), false)?,
                len,
                pin,
                std::io::sink(),
            )
            .with_context(|| format!("{name} не соответствует проверенной сборке Android 13."))?;
        }
        unpack(&source, work, PIN)?;
        let mut config = CONFIG.to_string();
        if only_virtio() {
            config.push_str("ro.hardware.vulkan = virtio\n");
        }
        write_once(&work.join("waydroid.cfg"), config.as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn fixture() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("layer");
        fs::create_dir_all(data.join("system/bin/arm64")).unwrap();
        let mut checks = String::new();
        for path in ["LICENSE.art", "system/bin/arm64/linker64"] {
            fs::write(data.join(path), path).unwrap();
            checks.push_str(&format!("{:x}  {path}\n", Sha256::digest(path.as_bytes())));
        }
        fs::write(data.join(SUMS), &checks).unwrap();
        (dir, format!("{:x}", Sha256::digest(&checks)))
    }
    #[test]
    fn modes_and_atomic_publish() {
        let (root, pin) = fixture();
        let stage = root.path().join("work");
        let layer = directory(&root.path().join("layer")).unwrap();
        transaction(&stage, |work| unpack(&layer, work, &pin)).unwrap();
        for (name, mode) in [
            ("notice/LICENSE.art", 0o644),
            ("overlay/system/bin", 0o751),
            ("overlay/system/bin/arm64/linker64", 0o755),
        ] {
            assert_eq!(fs::metadata(stage.join(name)).unwrap().mode() & 0o777, mode);
        }
        assert!(transaction(&stage, |_| Ok(())).is_err());
    }
    #[test]
    fn reject_late_collisions_and_invalid_input() {
        let (root, pin) = fixture();
        let stage = root.path().join("work");
        assert!(transaction(&stage, |_| Ok(fs::create_dir(&stage)?)).is_err());
        fs::remove_dir(&stage).unwrap();
        let src = root.path().join("layer");
        let layer = directory(&src).unwrap();
        let bad = |digest: &str| {
            assert!(transaction(&stage, |work| unpack(&layer, work, digest)).is_err());
            assert!(!stage.exists());
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        };
        bad("wrong");
        fs::write(src.join("EXTRA"), "").unwrap();
        bad(&pin);
        fs::remove_file(src.join("EXTRA")).unwrap();
        fs::write(src.join("LICENSE.art"), "same length").unwrap();
        bad(&pin);
        fs::remove_file(src.join("LICENSE.art")).unwrap();
        fs::write(src.join("system/bin/arm64/linker64"), "LICENSE.art").unwrap();
        symlink("system/bin/arm64/linker64", src.join("LICENSE.art")).unwrap();
        bad(&pin);
    }
    #[test]
    fn reject_traversal_and_duplicate_records() {
        let h = "0".repeat(64);
        for path in ["/var", "system/../data", "other", ""] {
            assert!(entries(&format!("{h}  {path}")).is_err());
        }
        assert!(entries(&format!("{h}  NOTICE\n{h}  NOTICE\n")).is_err());
    }
}
