//! Derive TapShift's Android 17 disk from the pinned Guesthouse image.

use super::{clean_command, read_regular, storage_error};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

// Digest of the logical disk, independent of QCOW2 compression and layout.
pub(super) const REVISION: &str =
    "4a2f7eb6631de7871b3e949916be2e4d384fb545b9d851b628e670e43a1c3637";
const DISK_SIZE: u64 = 5 * 1024 * 1024 * 1024;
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

pub(super) fn stage(
    directory: &Path,
    base: &Path,
    qemu_img: &Path,
) -> Result<(tempfile::TempDir, PathBuf), String> {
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
    eprintln!("Подготовка системного диска Android 17.");
    let raw = staging.path().join("vda.raw");
    let output = staging.path().join("vda.qcow2");
    qemu_img_command(
        qemu_img,
        &["convert", "-f", "qcow2", "-O", "raw"],
        base,
        &raw,
    )?;
    patch_init(&raw)?;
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

fn patch_init(path: &Path) -> Result<(), String> {
    let invalid = || "Системный диск Android не соответствует закреплённому образу.".to_owned();
    let mut disk = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(storage_error)?;
    if disk.metadata().map_err(storage_error)?.len() != DISK_SIZE {
        return Err(invalid());
    }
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
    disk.rewind().map_err(storage_error)?;
    let mut digest = Sha256::new();
    let size = io::copy(&mut disk, &mut digest).map_err(storage_error)?;
    if size != DISK_SIZE || format!("{:x}", digest.finalize()) != REVISION {
        return Err(invalid());
    }
    Ok(())
}

fn qemu_img_command(
    program: &Path,
    options: &[&str],
    from: &Path,
    to: &Path,
) -> Result<(), String> {
    let output = clean_command("timeout")
        .args(["--signal=KILL", "180s"])
        .arg(program)
        .args(options)
        .args([from, to])
        .output()
        .map_err(storage_error)?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "Не удалось подготовить системный диск Android. qemu-img {} завершился с {}. {} {}",
        options[0],
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}
