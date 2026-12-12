//! Prepare the pinned Android 13 ARM64 layer in a private, unpublished directory.

use rustix::fs::{CWD, Dir, Mode, OFlags, fchmod, mkdirat, openat};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    os::fd::AsFd,
    path::Path,
};

const MANIFEST: &str = "SHA256SUMS";
const REVISION: &str = "03b825e715533de5d43d6363a2439fe87a530f9fd51bb9995b4e667fb025a167";
const MANIFEST_LIMIT: u64 = 8192;
// The largest file in this revision is libart.so (10,179,024 bytes).
const FILE_LIMIT: u64 = 12 * 1024 * 1024;

pub(super) fn stage(source: &Path, work: &Path) -> Result<(), String> {
    stage_checked(source, work, REVISION)
        .map_err(|error| format!("Не удалось подготовить слой ARM64 для Waydroid. {error}"))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn directory(parent: impl AsFd, path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(parent, path, flags, Mode::empty())?.into())
}

fn new_directory(parent: &File, name: &str, mode: u32) -> io::Result<File> {
    mkdirat(parent, name, Mode::RWXU)?;
    let dir = directory(parent, Path::new(name))?;
    fchmod(&dir, Mode::from_raw_mode(mode))?;
    Ok(dir)
}

fn checked_bytes(parent: &File, name: &str, expected: &str, limit: u64) -> io::Result<Vec<u8>> {
    // Never block opening a FIFO in place of a regular file.
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = File::from(openat(parent, name, flags, Mode::empty())?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(invalid(format!("Недопустимый файл слоя {name}.")));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(metadata.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != metadata.len() || format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(invalid(format!("Не совпадает SHA-256 файла {name}.")));
    }
    Ok(bytes)
}

fn stage_checked(source: &Path, work: &Path, revision: &str) -> io::Result<()> {
    let source = directory(CWD, source)?;
    let work = directory(CWD, work)?;
    for entry in Dir::read_from(&work)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(invalid("Каталог подготовки слоя должен быть пустым."));
        }
    }

    // Verify the manifest before interpreting any path. Only names returned by
    // the kernel for direct children ever reach openat/mkdirat below.
    let manifest = checked_bytes(&source, MANIFEST, revision, MANIFEST_LIMIT)?;
    let text = std::str::from_utf8(&manifest).map_err(|_| invalid("Повреждён SHA256SUMS."))?;
    let mut hashes = BTreeMap::new();
    hashes.insert(MANIFEST, revision);
    for line in text.lines() {
        let (hash, path) = line
            .split_once("  ")
            .ok_or_else(|| invalid("Повреждён SHA256SUMS."))?;
        if hashes.insert(path, hash).is_some() {
            return Err(invalid("Повторяющийся путь в SHA256SUMS."));
        }
    }

    let overlay = new_directory(&work, "overlay", 0o755)?;
    let notice = new_directory(&work, "notice", 0o755)?;
    new_directory(&overlay, "vendor", 0o755)?;
    copy_tree(&source, &overlay, &notice, "", &mut hashes)?;
    if let Some((path, _)) = hashes.first_key_value() {
        return Err(invalid(format!("В слое отсутствует {path}.")));
    }
    notice.sync_all()?;
    work.sync_all()
}

fn copy_tree(
    source: &File,
    target: &File,
    notice: &File,
    prefix: &str,
    hashes: &mut BTreeMap<&str, &str>,
) -> io::Result<()> {
    for entry in Dir::read_from(source)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| invalid("Некорректное имя файла слоя."))?;
        if matches!(name, "." | "..") {
            continue;
        }
        let path = format!("{prefix}{name}");
        if let Some(hash) = hashes.remove(path.as_str()) {
            let bytes = checked_bytes(source, name, hash, FILE_LIMIT)?;
            let parent = if prefix.is_empty() { notice } else { target };
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut out = File::from(openat(parent, name, flags, Mode::RWXU)?);
            out.write_all(&bytes)?;
            let mode = match path.as_str() {
                "system/bin/arm64/app_process64" | "system/bin/arm64/linker64" => 0o755,
                _ => 0o644,
            };
            fchmod(&out, Mode::from_raw_mode(mode))?;
            out.sync_all()?;
        } else {
            let next = format!("{path}/");
            if !next.starts_with("system/") || !hashes.keys().any(|key| key.starts_with(&next)) {
                return Err(invalid(format!("Неожиданный путь в слое {path}.")));
            }
            let child = directory(source, Path::new(name))?;
            let mode = if path == "system/bin" { 0o751 } else { 0o755 };
            let dest = new_directory(target, name, mode)?;
            copy_tree(&child, &dest, notice, &next, hashes)?;
        }
    }
    target.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn with_layer(test: impl FnOnce(&Path, &Path, &str)) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tapshift-layer-{}-{id}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let root = Fixture(path);
        let source = root.0.join("source");
        let work = root.0.join("work");
        fs::create_dir_all(source.join("system/bin/arm64")).unwrap();
        fs::create_dir(&work).unwrap();
        let mut sums = String::new();
        for name in ["NOTICE", "system/bin/arm64/linker64", "system/config"] {
            fs::write(source.join(name), name).unwrap();
            sums.push_str(&format!("{:x}  {name}\n", Sha256::digest(name)));
        }
        fs::write(source.join(MANIFEST), &sums).unwrap();
        test(&source, &work, &format!("{:x}", Sha256::digest(&sums)));
    }

    #[test]
    fn stages_only_the_verified_layout_with_android_modes() {
        with_layer(|source, work, revision| {
            fs::set_permissions(
                source.join("system/config"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            stage_checked(source, work, revision).unwrap();
            for (name, mode) in [
                ("overlay", 0o755),
                ("overlay/system/bin", 0o751),
                ("overlay/system/bin/arm64", 0o755),
                ("overlay/system/bin/arm64/linker64", 0o755),
                ("overlay/system/config", 0o644),
                ("overlay/vendor", 0o755),
                ("notice/NOTICE", 0o644),
                ("notice/SHA256SUMS", 0o644),
            ] {
                assert_eq!(
                    fs::metadata(work.join(name)).unwrap().permissions().mode() & 0o7777,
                    mode,
                    "{name}"
                );
            }
            assert!(
                fs::read_dir(work.join("overlay/vendor"))
                    .unwrap()
                    .next()
                    .is_none()
            );
            assert_eq!(fs::read(work.join("notice/NOTICE")).unwrap(), b"NOTICE");
            assert!(!work.join("overlay/NOTICE").exists());
        });
    }

    #[test]
    fn rejects_wrong_manifest_corrupt_files_and_extras() {
        with_layer(|source, work, _| {
            assert!(stage(source, work).is_err());
            assert!(fs::read_dir(work).unwrap().next().is_none());
        });
        with_layer(|source, work, revision| {
            fs::write(source.join("system/config"), "wrong content").unwrap();
            assert!(stage_checked(source, work, revision).is_err());
            assert!(!work.join("overlay/system/config").exists());
        });
        with_layer(|source, work, revision| {
            fs::remove_file(source.join("NOTICE")).unwrap();
            assert!(stage_checked(source, work, revision).is_err());
        });
        with_layer(|source, work, revision| {
            fs::write(source.join("system/extra"), "unlisted").unwrap();
            assert!(stage_checked(source, work, revision).is_err());
            assert!(!work.join("overlay/system/extra").exists());
        });
    }

    #[test]
    fn rejects_symlinks_even_when_their_contents_are_correct() {
        for name in [MANIFEST, "system/bin", "system/config"] {
            with_layer(|source, work, revision| {
                let original = source.join(name);
                let outside = work.with_file_name("outside");
                fs::rename(&original, &outside).unwrap();
                symlink(&outside, &original).unwrap();
                assert!(stage_checked(source, work, revision).is_err(), "{name}");
            });
        }
    }

    #[test]
    fn rejects_nonempty_work_or_oversized_manifest() {
        with_layer(|source, work, revision| {
            fs::write(work.join("keep"), "original").unwrap();
            assert!(stage_checked(source, work, revision).is_err());
            assert_eq!(fs::read(work.join("keep")).unwrap(), b"original");
        });
        with_layer(|source, work, _| {
            let oversized = vec![b' '; MANIFEST_LIMIT as usize + 1];
            fs::write(source.join(MANIFEST), &oversized).unwrap();
            let revision = format!("{:x}", Sha256::digest(oversized));
            assert!(stage_checked(source, work, &revision).is_err());
        });
    }
}
