//! Derive TapShift's Android 17 disk from the pinned Guesthouse image.

use super::{clean_command, read_regular, storage_error};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

// Digest of the logical disk, independent of QCOW2 compression and layout.
pub(super) const REVISION: &str =
    "4a2f7eb6631de7871b3e949916be2e4d384fb545b9d851b628e670e43a1c3637";
const DISK_SIZE: u64 = 5 * 1024 * 1024 * 1024;
// SHA-256 of all logical bytes outside misc, metadata, cache and persist,
// concatenated in GPT order. Both GPTs and the EFI partition are included.
const LEGACY_SYSTEM: &str = "e86796a183fbf8c0e3d5a3ba6d566c4534725cfbd93f48a10ede5229ba56e9d4";
const UPDATED_SYSTEM: &str = "460e6a16c491facb92cea089bd9a8c73db3928c60268e8d8b2684d6764f70996";
const STAGE_PREFIX: &str = ".android-image-";
const STAGE_MARKER: &str = "tapshift-disk-stage";
// Locations of the size and data of surfaceflinger.rc in this exact base.
const INIT_SIZE_OFFSET: u64 = 1_511_026_436;
const INIT_DATA_OFFSET: u64 = 1_621_184_512;
const OLD_INIT_LEN: usize = 233;
const OLD_INIT_HASH: &str = "c6f8279f4fff66ff9add26a521a01dbd563a38576c0f85e2c7d88de78e2c167d";
const SERVICE_CLASS_END: usize = 75;
const DISABLE_AUTOSTART: &[u8] = b"    disabled\n";
const START_AFTER_EGL: &[u8] = br"
# The virtio image selects the EGL implementation after class core is started.
# Start once the selected backend and the common allocator are available.
on property:ro.hardware.egl=* && property:init.svc.vendor.graphics.allocator.minigbm_upstream=running
    start surfaceflinger
";
const NEW_INIT_LEN: usize = OLD_INIT_LEN + DISABLE_AUTOSTART.len() + START_AFTER_EGL.len();

#[derive(Clone, Copy)]
enum Source {
    Pristine,
    Initialized,
}

pub(super) fn stage(
    directory: &Path,
    base: &Path,
    qemu_img: &Path,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    stage_system(directory, base, qemu_img, Source::Pristine)
}

pub(super) fn stage_legacy_update(
    directory: &Path,
    previous_disk: &Path,
    qemu_img: &Path,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    if ensure_standalone_qcow2(previous_disk, qemu_img)? != DISK_SIZE {
        return Err("Размер прежнего системного диска Android не соответствует образу.".into());
    }
    stage_system(directory, previous_disk, qemu_img, Source::Initialized)
}

pub(super) fn stage_pinned(
    directory: &Path,
    source: &Path,
    expected: &str,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    // On Linux x86-64 O_PATH opens only a reference. Check the inode before
    // asking for an actual read handle, including if the caller changed it.
    const O_PATH: i32 = 0o10000000;
    const O_NOFOLLOW: i32 = 0o400000;
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(O_PATH | O_NOFOLLOW)
        .open(source)
        .map_err(storage_error)?;
    let metadata = handle.metadata().map_err(storage_error)?;
    if !metadata.is_file() || metadata.len() < 72 {
        return Err("Для импорта нужен обычный файл QCOW2 без символьной ссылки.".into());
    }
    let source =
        File::open(format!("/proc/self/fd/{}", handle.as_raw_fd())).map_err(storage_error)?;

    let staging = new_stage(directory)?;
    let path = staging.path().join("vda.qcow2");
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(storage_error)?;
    let size = metadata.len();
    let mut input = source.take(size.saturating_add(1));
    let mut hash = Sha256::new();
    let mut block = [0; 128 * 1024];
    loop {
        let count = input.read(&mut block).map_err(storage_error)?;
        if count == 0 {
            break;
        }
        hash.update(&block[..count]);
        output.write_all(&block[..count]).map_err(storage_error)?;
    }
    if output.metadata().map_err(storage_error)?.len() != size
        || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected)
    {
        return Err("Локальный образ Guesthouse не прошёл проверку SHA-256.".into());
    }
    output.sync_all().map_err(storage_error)?;
    Ok((staging, path))
}

fn new_stage(directory: &Path) -> Result<tempfile::TempDir, String> {
    // The caller holds the data-root lock. Each attempt gets its own paths,
    // including when a previous qemu-img process is still shutting down.
    clean_interrupted_stages(directory)?;
    let staging = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(directory)
        .map_err(storage_error)?;
    File::create_new(staging.path().join(STAGE_MARKER))
        .and_then(|mut marker| {
            marker.write_all(STAGE_MARKER.as_bytes())?;
            marker.sync_all()
        })
        .map_err(storage_error)?;
    Ok(staging)
}

fn stage_system(
    directory: &Path,
    base: &Path,
    qemu_img: &Path,
    source: Source,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    let staging = new_stage(directory)?;
    eprintln!("Подготовка системного диска Android 17.");
    let raw = staging.path().join("vda.raw");
    let output = staging.path().join("vda.qcow2");
    qemu_img_command(
        qemu_img,
        &["convert", "-f", "qcow2", "-O", "raw"],
        base,
        &raw,
    )?;
    patch_init(&raw, source)?;
    qemu_img_command(
        qemu_img,
        &["convert", "-f", "raw", "-O", "qcow2", "-c", "-m", "2"],
        &raw,
        &output,
    )?;
    qemu_img_command(
        qemu_img,
        &["compare", "-f", "raw", "-F", "qcow2"],
        &raw,
        &output,
    )?;
    fs::remove_file(raw).map_err(storage_error)?;
    Ok((staging, output))
}

fn clean_interrupted_stages(directory: &Path) -> Result<(), String> {
    let uid = directory.metadata().map_err(storage_error)?.uid();
    for entry in fs::read_dir(directory).map_err(storage_error)? {
        let entry = entry.map_err(storage_error)?;
        if !entry.file_name().to_str().is_some_and(|name| {
            name.strip_prefix(STAGE_PREFIX).is_some_and(|suffix| {
                suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        }) {
            continue;
        }
        let metadata = entry.metadata().map_err(storage_error)?;
        if metadata.is_dir()
            && metadata.uid() == uid
            && metadata.mode() & 0o077 == 0
            && read_regular(&entry.path().join(STAGE_MARKER), 32)
                .as_deref()
                .ok()
                == Some(STAGE_MARKER)
        {
            fs::remove_dir_all(entry.path()).map_err(storage_error)?;
        }
    }
    Ok(())
}

// Hash both alternating sets of extents in one pass. The mutable fingerprint
// is specific to this machine and must survive the edits byte for byte.
fn extent_digests(disk: &mut File) -> io::Result<(String, String)> {
    let mut system = Sha256::new();
    let mut state = Sha256::new();
    let mut start = 0;
    disk.rewind()?;
    let mut reader = io::BufReader::with_capacity(256 * 1024, disk);
    for (end, mutable) in [
        (8_914_944 * 512, false),
        (9_084_928 * 512, true), // misc, metadata, cache
        (9_609_216 * 512, false),
        (9_641_984 * 512, true), // persist
        (DISK_SIZE, false),
    ] {
        let length = end - start;
        let digest = if mutable { &mut state } else { &mut system };
        if io::copy(&mut (&mut reader).take(length), digest)? != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        start = end;
    }
    Ok((
        format!("{:x}", system.finalize()),
        format!("{:x}", state.finalize()),
    ))
}

fn patch_init(path: &Path, source: Source) -> Result<(), String> {
    let invalid = || "Системный диск Android не соответствует закреплённому образу.".to_owned();
    let mut disk = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(storage_error)?;
    if disk.metadata().map_err(storage_error)?.len() != DISK_SIZE {
        return Err(invalid());
    }
    let saved_state = match source {
        Source::Pristine => None,
        Source::Initialized => {
            let (system, state) = extent_digests(&mut disk).map_err(storage_error)?;
            if system != LEGACY_SYSTEM {
                return Err(invalid());
            }
            Some(state)
        }
    };
    let mut size = [0; 4];
    let mut config = [0; NEW_INIT_LEN];
    disk.seek(SeekFrom::Start(INIT_SIZE_OFFSET))
        .map_err(storage_error)?;
    disk.read_exact(&mut size).map_err(storage_error)?;
    disk.seek(SeekFrom::Start(INIT_DATA_OFFSET))
        .map_err(storage_error)?;
    disk.read_exact(&mut config).map_err(storage_error)?;
    if u32::from_le_bytes(size) as usize != OLD_INIT_LEN
        || format!("{:x}", Sha256::digest(&config[..OLD_INIT_LEN])) != OLD_INIT_HASH
        || config[OLD_INIT_LEN..].iter().any(|&byte| byte != 0)
    {
        return Err(invalid());
    }

    disk.seek(SeekFrom::Start(INIT_SIZE_OFFSET))
        .map_err(storage_error)?;
    disk.write_all(&(NEW_INIT_LEN as u32).to_le_bytes())
        .map_err(storage_error)?;
    disk.seek(SeekFrom::Start(INIT_DATA_OFFSET))
        .map_err(storage_error)?;
    let revised = [
        &config[..SERVICE_CLASS_END],
        DISABLE_AUTOSTART,
        &config[SERVICE_CLASS_END..OLD_INIT_LEN],
        START_AFTER_EGL,
    ];
    for edit in revised {
        disk.write_all(edit).map_err(storage_error)?;
    }
    if let Some(saved) = saved_state {
        let (system, state) = extent_digests(&mut disk).map_err(storage_error)?;
        if system != UPDATED_SYSTEM || state != saved {
            return Err(invalid());
        }
    } else {
        disk.rewind().map_err(storage_error)?;
        let mut digest = Sha256::new();
        let size = io::copy(&mut disk, &mut digest).map_err(storage_error)?;
        if size != DISK_SIZE || format!("{:x}", digest.finalize()) != REVISION {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn ensure_standalone_qcow2(path: &Path, qemu_img: &Path) -> Result<u64, String> {
    let invalid = || {
        "Требуется самостоятельный диск QCOW2 без снимков, шифрования образа и внешних файлов."
            .to_owned()
    };
    if !path.symlink_metadata().map_err(storage_error)?.is_file() {
        return Err(invalid());
    }
    // Reject backing files and external data before opening the image with
    // QEMU. Android's guest-side encryption is independent of these fields.
    let mut file = File::open(path).map_err(storage_error)?;
    let mut header = [0; 72];
    file.read_exact(&mut header).map_err(storage_error)?;
    let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
    // Both backing-file fields, the image encryption method, and the number
    // of internal snapshots must all be zero.
    if header[..4] != *b"QFI\xfb"
        || !matches!(version, 2 | 3)
        || header[8..20] != [0; 12]
        || header[32..36] != [0; 4]
        || header[60..64] != [0; 4]
    {
        return Err(invalid());
    }
    if version == 3 {
        let mut flags = [0; 8];
        file.read_exact(&mut flags).map_err(storage_error)?;
        // Incompatible feature bits 0 through 2: dirty, corrupt, data file.
        if u64::from_be_bytes(flags) & 7 != 0 {
            return Err(invalid());
        }
    }
    let output = run_qemu_img(qemu_img, &["info", "-f", "qcow2", "--output=json"], &[path])?;
    if !output.status.success() {
        return Err(qemu_error("info", &output));
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Не удалось прочитать параметры QCOW2.".to_owned())?;
    if info["format"] != "qcow2"
        || !info["backing-filename"].is_null()
        || !info["format-specific"]["data"]["data-file"].is_null()
        || !info["format-specific"]["data"]["bitmaps"].is_null()
    {
        return Err(invalid());
    }
    info["virtual-size"].as_u64().ok_or_else(invalid)
}

pub(super) fn userdata_needs_preservation(
    previous: &Path,
    blank: &Path,
    qemu_img: &Path,
) -> Result<bool, String> {
    ensure_standalone_qcow2(previous, qemu_img)?;
    ensure_standalone_qcow2(blank, qemu_img)?;
    let output = run_qemu_img(
        qemu_img,
        &["compare", "-q", "-f", "qcow2", "-F", "qcow2"],
        &[previous, blank],
    )?;
    match output.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(qemu_error("compare", &output)),
    }
}

fn run_qemu_img(
    program: &Path,
    options: &[&str],
    paths: &[&Path],
) -> Result<std::process::Output, String> {
    clean_command("timeout")
        .args(["--signal=KILL", "180s"])
        .arg(program)
        .args(options)
        .args(paths)
        .output()
        .map_err(storage_error)
}

fn qemu_error(operation: &str, output: &std::process::Output) -> String {
    format!(
        "Не удалось подготовить диск Android. qemu-img {operation} завершился с {}. {} {}",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

fn qemu_img_command(
    program: &Path,
    options: &[&str],
    from: &Path,
    to: &Path,
) -> Result<(), String> {
    let output = run_qemu_img(program, options, &[from, to])?;
    if output.status.success() {
        Ok(())
    } else {
        Err(qemu_error(options[0], &output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_only_the_pinned_bytes_of_a_regular_file() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.qcow2");
        let data = [71; 8193];
        fs::write(&source, data).unwrap();
        let pin = format!("{:x}", Sha256::digest(data));
        let (_stage, staged_image) = stage_pinned(directory.path(), &source, &pin).unwrap();
        assert_eq!(fs::read(&staged_image).unwrap(), data);
        assert_eq!(staged_image.metadata().unwrap().mode() & 0o777, 0o600);

        let symlink = directory.path().join("symlink");
        std::os::unix::fs::symlink(&source, &symlink).unwrap();
        for invalid in [&symlink, directory.path(), Path::new("/dev/null")] {
            let error = stage_pinned(directory.path(), invalid, &pin).unwrap_err();
            assert!(error.contains("обычный файл"), "{error}");
        }
    }

    #[test]
    fn refuses_external_or_snapshot_qcow2_before_invoking_qemu() {
        let stage = tempfile::tempdir().unwrap();
        let disk = stage.path().join("disk.qcow2");
        let absent_qemu = stage.path().join("unused-qemu-img");
        let mut header = [0; 104];
        header[..4].copy_from_slice(b"QFI\xfb");
        header[4..8].copy_from_slice(&3_u32.to_be_bytes());
        for (index, flag) in [(15, 32), (19, 8), (35, 1), (63, 1), (79, 4)] {
            header[index] = flag;
            fs::write(&disk, header).unwrap();
            let error = ensure_standalone_qcow2(&disk, &absent_qemu).unwrap_err();
            assert!(error.contains("самостоятельный диск QCOW2"), "{error}");
            header[index] = 0;
        }
    }
}
