use super::{read_regular, storage_error, sync_directory, valid_image_hash};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const SEED_HASH: &str = "uefi-vars-sha256";
const VARS_SIZE: u64 = 128 * 1024;
const PARTITIONS: [&str; 7] = [
    "system",
    "system_ext",
    "system_dlkm",
    "vendor",
    "vendor_dlkm",
    "product",
    "odm",
];

pub(super) fn check_firmware() -> Result<(), String> {
    // Trust system updates, but reject a different pflash geometry before staging the disk.
    let code = Path::new("/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd");
    if code.symlink_metadata().is_ok_and(|info| {
        info.is_file()
            && info.len() == 2 * 1024 * 1024 - VARS_SIZE
            && info.uid() == 0
            && info.mode() & 0o022 == 0
    }) {
        Ok(())
    } else {
        Err("Для защищённого импорта нужна системная прошивка Fedora OVMF_CODE.secboot.fd (1920 КиБ).".into())
    }
}

pub(super) fn check_store(directory: &Path) -> Result<(), String> {
    let info = directory
        .join("OVMF_VARS.fd")
        .symlink_metadata()
        .map_err(storage_error)?;
    if !info.is_file()
        || info.len() != VARS_SIZE
        || info.nlink() != 1
        || info.mode() & 0o077 != 0
        || info.uid() != super::lifecycle::uid()?
    {
        return Err(
            "Для защищённого профиля нужен отдельный файл OVMF VARS размером 128 КиБ.".into(),
        );
    }
    Ok(())
}

pub(super) fn load_vars(path: &Path, expected: &str) -> Result<Vec<u8>, String> {
    // O_NOFOLLOW | O_NONBLOCK also avoids blocking on a FIFO supplied as a file.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(0o400000 | 0o4000)
        .open(path)
        .map_err(storage_error)?;
    let meta = file.metadata().map_err(storage_error)?;
    let mut vars = Vec::new();
    if !meta.is_file() || meta.len() != VARS_SIZE {
        return Err("Для защищённого профиля нужен raw-файл OVMF VARS размером 128 КиБ.".into());
    }
    file.take(VARS_SIZE + 1)
        .read_to_end(&mut vars)
        .map_err(storage_error)?;
    if vars.len() as u64 != VARS_SIZE || format!("{:x}", Sha256::digest(&vars)) != expected {
        return Err("Файл OVMF VARS не прошёл проверку SHA-256.".into());
    }
    Ok(vars)
}

pub(super) fn install_vars(
    profile: &Path,
    directory: &Path,
    vars: &[u8],
    expected: &str,
) -> Result<(), String> {
    let destination = directory.join("OVMF_VARS.fd");
    check_store(directory)?;
    let mut seed = tempfile::NamedTempFile::new_in(directory).map_err(storage_error)?;
    seed.write_all(vars).map_err(storage_error)?;
    seed.as_file().sync_all().map_err(storage_error)?;
    // Reserve the one-time enrollment before replacing Guesthouse's blank store.
    // This profile stays pending until the entire boot and shutdown have succeeded.
    let mut digest = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(profile.join(SEED_HASH))
        .map_err(storage_error)?;
    digest
        .write_all(expected.as_bytes())
        .map_err(storage_error)?;
    digest.sync_all().map_err(storage_error)?;
    sync_directory(profile)?;
    seed.persist(destination)
        .map_err(|error| storage_error(error.error))?;
    sync_directory(directory)
}

pub(super) fn has_seed(profile: &Path) -> Result<bool, String> {
    match profile.join(SEED_HASH).symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(storage_error(error)),
    }
}

pub(super) fn seed_hash(profile: &Path) -> Result<String, String> {
    let hash = read_regular(&profile.join(SEED_HASH), 64).map_err(storage_error)?;
    if !valid_image_hash(&hash) {
        return Err("В профиле повреждена SHA-256 исходных переменных Secure Boot.".into());
    }
    Ok(hash)
}

// OVMF waits for a key at its menu and cannot handle an Android power button.
// Only an unbootable, newly staged guest may be powered off at this point.
pub(super) fn stalled_in_firmware(path: &Path) -> bool {
    read_regular(path, 8192).is_ok_and(|log| {
        log.contains("Access Denied -- rejected probably by Secure Boot")
            && log.contains("BdsDxe: No bootable option or device was found.")
            && !log.contains("] Linux version ")
    })
}

// Guesthouse caps serial.log at 64 MiB. A serial console can include binary bytes.
// Check a bounded snapshot so an earlier sys.boot_completed can't mask a reboot.
fn read_console(path: &Path) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 64 << 20;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(0o400000 | 0o4000)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(io::Error::other("Некорректный журнал загрузки Guesthouse."));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("Превышен размер журнала Guesthouse."));
    }
    Ok(bytes)
}

pub(super) fn boot_ready(path: &Path) -> io::Result<bool> {
    boot_protected(&String::from_utf8_lossy(&read_console(path)?))
}

pub(super) fn check_import(path: &Path, previous: Option<&str>) -> Result<String, String> {
    let bytes = read_console(path).map_err(storage_error)?;
    let log = String::from_utf8_lossy(&bytes);
    if !boot_protected(&log).map_err(|error| error.to_string())? {
        return Err("Не удалось подтвердить текущую загрузку Android.".into());
    }
    let boot = log
        .rsplit_once("] Linux version ")
        .map_or(log.as_ref(), |(_, tail)| tail);
    check_graphics_and_format(boot).map_err(|error| error.to_string())?;
    let (startup, _) = boot
        .split_once("init: processing action (sys.boot_completed=1)")
        .ok_or("Android не подтвердил завершение загрузки.")?;
    for (device, path, fs) in [
        ("metadata", "/metadata", "ext4"),
        ("cache", "/cache", "ext4"),
        ("persist", "/mnt/vendor/persist", "vfat"),
    ] {
        let mount = format!(
            "init: [libfs_mgr] __mount(source=/dev/block/by-name/{device},target={path},type={fs})=0: Success"
        );
        if !startup.lines().any(|line| line.ends_with(&mount)) {
            return Err(format!("Android не подтвердил подключение {path}."));
        }
    }
    let id = userdata_id(startup, previous.is_some())
        .ok_or("Android не подтвердил подключение зашифрованного диска /data.")?;
    if previous.is_some_and(|expected| id != expected) {
        return Err("Файловая система /data изменилась после перезапуска Android.".into());
    }
    Ok(id.to_owned())
}

// Guesthouse creates a blank vdb. The first boot provisions ext4, then vold
// must reopen that same filesystem on the cold boot. Ignore the transient
// mount before fsck and any unrelated filesystem UUIDs outside mount_all.
fn userdata_id(startup: &str, reopen: bool) -> Option<&str> {
    let mut calls = startup.lines().filter_map(|line| {
        line.split_once("init: Calling: /system/bin/vdc cryptfs ")
            .map(|(_, args)| args.trim_end())
    });
    let call = calls.next()?;
    let expected = if reopen {
        "mountFstab /dev/block/vdb /data false"
    } else {
        "encryptFstab /dev/block/vdb /data true ext4 false 0"
    };
    if call != expected || calls.next().is_some() {
        return None;
    }
    let (_, after) = startup.split_once(call)?;
    let (mount, result) = after.split_once("init: Command 'mount_all --late'")?;
    if !result.lines().next()?.ends_with(" and succeeded") || mount.contains("vdc call failed") {
        return None;
    }
    let (_, checked) = mount.split_once("e2fsck: /dev/block/mapper/userdata: clean,")?;
    let mut ids = checked.lines().filter_map(|line| {
        let (_, ext4) = line.split_once("EXT4-fs (dm-")?;
        let (device, mounted) = ext4.split_once("): mounted filesystem ")?;
        device.parse::<u32>().ok()?;
        let (id, _) = mounted.split_once(" r/w ")?;
        Some(id)
    });
    let id = ids.next()?;
    let valid = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    (valid && ids.next().is_none() && !checked.contains("unmounting filesystem")).then_some(id)
}

// Android can report sys.boot_completed even after a failed filesystem
// format or SurfaceFlinger crash. Never promote that guest over a working one.
// Existing profiles keep Android's normal service recovery behavior.
fn check_graphics_and_format(boot: &str) -> io::Result<()> {
    let mut started = false;
    for line in boot.lines() {
        if line.contains("init: [libfs_mgr] fs_mgr_mount_all(): Format failed.") {
            return Err(io::Error::other(
                "Android не смог отформатировать раздел при первой загрузке. Проверьте подготовку файловых систем образа.",
            ));
        }
        if let Some((_, pid)) =
            line.split_once("init: ... started service 'surfaceflinger' has pid ")
            && pid.parse::<u32>().is_ok_and(|pid| pid != 0)
        {
            if started {
                return Err(io::Error::other(
                    "SurfaceFlinger перезапустился при загрузке Android.",
                ));
            }
            started = true;
        } else if line.contains("init: Service 'surfaceflinger' (pid ") {
            return Err(io::Error::other(
                "SurfaceFlinger завершился при загрузке Android.",
            ));
        }
    }
    if !started {
        return Err(io::Error::other(
            "Android не подтвердил запуск SurfaceFlinger.",
        ));
    }
    Ok(())
}

fn boot_protected(log: &str) -> io::Result<bool> {
    let mut mappings = [None; PARTITIONS.len()];
    let mut verified = [false; PARTITIONS.len()];
    let mut mounted = [None; PARTITIONS.len()];
    let mut kernel = false;
    let mut uefi = false;
    let mut avb = false;
    let mut ready = false;
    for line in log.lines() {
        if line.contains("Access Denied -- rejected probably by Secure Boot") {
            return Err(io::Error::other(
                "UEFI отклонила подпись загрузчика Android.",
            ));
        }
        if line.contains("[libfs_avb] vbmeta digest error isn't allowed") {
            return Err(io::Error::other(
                "Android Verified Boot отклонил контрольную сумму vbmeta.",
            ));
        }
        if line.contains("dm-verity device corrupted") {
            return Err(io::Error::other(
                "dm-verity обнаружил повреждение системного раздела Android.",
            ));
        }
        if line.contains("] Linux version ") {
            kernel = true;
            mappings.fill(None);
            verified.fill(false);
            mounted.fill(None);
            uefi = false;
            avb = false;
            ready = false;
        } else if line.contains("] reboot: Restarting system")
            || line.ends_with("] reboot: Power down")
            || line.contains("[Guesthouse: this log reached its size")
        {
            return Err(io::Error::other("Журнал текущего запуска Android прерван."));
        } else if line.ends_with("] Secure boot enabled") {
            uefi = kernel;
        } else if let Some((_, status)) =
            line.split_once("init: [libfs_avb] Returning avb_handle with status: ")
        {
            avb = status == "Success";
        } else if let Some((_, mapping)) =
            line.split_once("init: [libfs_mgr] Created logical partition ")
            && let Some((part, device)) = mapping.split_once(" on device ")
            && let Some(index) = PARTITIONS.iter().position(|name| *name == part)
        {
            mappings[index] = device
                .trim_end()
                .strip_prefix("/dev/block/dm-")
                .and_then(|id| id.parse::<u32>().ok());
            verified[index] = false;
            mounted[index] = None;
        } else if let Some((_, table)) = line.split_once("init: [libfs_avb] Built verity table: '")
        {
            let mut fields = table.trim_end_matches('\'').split_ascii_whitespace();
            let kind = fields.next();
            let data = fields.next();
            let tree = fields.next();
            if avb
                && kind == Some("1")
                && data == tree
                && let Some(id) = data
                    .and_then(|name| name.strip_prefix("/dev/block/dm-"))
                    .and_then(|id| id.parse::<u32>().ok())
                && fields.any(|field| field == "restart_on_corruption")
                && let Some(index) = mappings.iter().position(|mapping| *mapping == Some(id))
            {
                verified[index] = true;
            }
        } else if let Some((_, entry)) =
            line.split_once("init: [libfs_mgr] __mount(source=/dev/block/dm-")
            && entry.ends_with(")=0: Success")
            && let Some((device, target)) = entry.split_once(",target=/")
            && let Some((part, _)) = target.split_once(",type=")
            && let Some(index) = PARTITIONS.iter().position(|name| *name == part)
        {
            // A direct mount of the original logical partition skips the verity target.
            mounted[index] = device.parse::<u32>().ok().filter(|_| verified[index]);
        } else if super::boot_confirmed(line) {
            let distinct = mounted.iter().enumerate().all(|(i, target)| {
                target.is_some() && !mappings.contains(target) && !mounted[..i].contains(target)
            });
            if !(uefi && avb && distinct) {
                return Err(io::Error::other(
                    "Загрузка не подтвердила Secure Boot и dm-verity для всех системных разделов.",
                ));
            }
            ready = true;
        }
    }
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use super::*;
    const COMPLETE: &str =
        "init: processing action (sys.boot_completed=1) from (/system/etc/init/hw/init.rc:1)";
    const CREATE: &str = "encryptFstab /dev/block/vdb /data true ext4 false 0";
    const REOPEN: &str = "mountFstab /dev/block/vdb /data false";
    const UUID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn valid_boot() -> String {
        let mut log =
            "[ T0] Linux version 6.18\n[ T0] Secure boot enabled\ninit: [libfs_avb] Returning avb_handle with status: Success\n"
                .to_owned();
        for (index, part) in PARTITIONS.iter().enumerate() {
            log.push_str(&format!(
                "init: [libfs_mgr] Created logical partition {part} on device /dev/block/dm-{index}\n"
            ));
            log.push_str(&format!(
                "init: [libfs_avb] Built verity table: '1 /dev/block/dm-{index} /dev/block/dm-{index} 4096 4096 1 1 sha256 hash salt 1 restart_on_corruption'\n"
            ));
            log.push_str(&format!(
                "init: [libfs_mgr] __mount(source=/dev/block/dm-{},target=/{part},type=ext4)=0: Success\n",
                index + PARTITIONS.len()
            ));
        }
        log.push_str(&format!(
            "init: [libfs_mgr] __mount(source=/dev/block/by-name/metadata,target=/metadata,type=ext4)=0: Success\r\n\
             init: [libfs_mgr] __mount(source=/dev/block/by-name/persist,target=/mnt/vendor/persist,type=vfat)=0: Success\r\n\
             init: [libfs_mgr] __mount(source=/dev/block/by-name/cache,target=/cache,type=ext4)=0: Success\r\n\
             init: Calling: /system/bin/vdc cryptfs {CREATE}  \r\n\
             EXT4-fs (dm-64): mounted filesystem {UUID} r/w with ordered data mode.\r\n\
             EXT4-fs (dm-64): unmounting filesystem {UUID}.\r\n\
             e2fsck: /dev/block/mapper/userdata: clean, 12/1048576 files\r\n\
             EXT4-fs (dm-64): mounted filesystem {UUID} r/w with ordered data mode.\r\n\
             init: Command 'mount_all --late' action=late-fs took 110ms and succeeded\r\n{COMPLETE}"
        ));
        log
    }

    #[test]
    fn secure_boot_requires_verity_on_each_mounted_partition_in_the_latest_boot() {
        let log = valid_boot();
        assert!(boot_protected(&log).unwrap());
        let next = format!("{log}\n[ T0] Linux version 6.18\n");
        assert!(!boot_protected(&next).unwrap());
        assert!(boot_protected(&format!("{next}{COMPLETE}")).is_err());
        assert!(boot_protected(&format!("{next}{log}")).unwrap());
        for (old, new) in [
            (
                "Created logical partition vendor ",
                "Created logical partition firmware ",
            ),
            ("restart_on_corruption", "ignore_corruption"),
            ("Secure boot enabled", "Secure boot disabled"),
            ("status: Success", "status: VerificationError"),
            ("target=/product,", "target=/other,"),
            ("dm-7,target=/system,", "dm-0,target=/system,"),
            ("dm-10,target=/vendor,", "dm-7,target=/vendor,"),
            ("dm-7,target=/system,", "dm-X,target=/system,"),
        ] {
            assert!(boot_protected(&log.replace(old, new)).is_err(), "{old}");
        }
    }

    #[test]
    fn firmware_menu_requires_an_explicit_rejection_and_no_kernel() {
        let mut serial = tempfile::NamedTempFile::new().unwrap();
        writeln!(serial, "Access Denied -- rejected probably by Secure Boot").unwrap();
        assert!(!stalled_in_firmware(serial.path()));
        writeln!(serial, "BdsDxe: No bootable option or device was found.").unwrap();
        assert!(stalled_in_firmware(serial.path()));
        writeln!(serial, "[ T0] Linux version 6.18").unwrap();
        assert!(!stalled_in_firmware(serial.path()));
    }

    #[test]
    fn rejects_known_boot_failures_without_waiting_for_android() {
        for failure in [
            "Access Denied -- rejected probably by Secure Boot",
            "init: [libfs_avb] vbmeta digest error isn't allowed",
            "reboot: Restarting system with command 'dm-verity device corrupted'",
        ] {
            assert!(boot_protected(failure).is_err());
            assert!(boot_protected(&format!("{}\n{failure}", valid_boot())).is_err());
        }
        let mut serial = tempfile::NamedTempFile::new().unwrap();
        serial.write_all(b"\xff\xfe\n").unwrap();
        serial.write_all(valid_boot().as_bytes()).unwrap();
        assert!(boot_ready(serial.path()).unwrap());
    }

    #[test]
    fn failed_partition_format_prevents_promotion_even_if_android_reports_success() {
        let failure = "init: [libfs_mgr] fs_mgr_mount_all(): Format failed. Suggest recovery...";
        let log = valid_boot().replace(
            COMPLETE,
            &format!(
                "{failure}\ninit: ... started service 'surfaceflinger' has pid 611\n{COMPLETE}"
            ),
        );
        let serial = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(serial.path(), log).unwrap();
        assert!(boot_ready(serial.path()).unwrap());
        let error = check_import(serial.path(), None).unwrap_err();
        assert!(error.contains("отформатировать"));
    }

    #[test]
    fn fresh_import_requires_a_single_surfaceflinger_process_in_the_current_boot() {
        const START: &str = "init: ... started service 'surfaceflinger' has pid 671\r\n";
        const CRASH: &str = "init: Service 'surfaceflinger' (pid 671) received SIGABRT\r\n";
        let valid = valid_boot();
        let log = valid.replace(COMPLETE, &format!("{START}{COMPLETE}"));
        let serial = tempfile::NamedTempFile::new().unwrap();
        for bad in [
            valid.clone(),
            format!("{log}\n{valid}"),
            format!("{log}\n{CRASH}"),
            log.replace(START, &format!("{START}{CRASH}{START}")),
            log.replace(START, &format!("{START}{START}")),
        ] {
            std::fs::write(serial.path(), bad).unwrap();
            assert!(check_import(serial.path(), None).is_err());
            assert!(boot_ready(serial.path()).unwrap());
        }
        std::fs::write(serial.path(), format!("{CRASH}{log}")).unwrap();
        assert!(check_import(serial.path(), None).is_ok());
    }

    #[test]
    fn import_requires_reopening_the_same_encrypted_filesystem_after_a_cold_boot() {
        let serial = tempfile::NamedTempFile::new().unwrap();
        let first = valid_boot().replace(
            COMPLETE,
            &format!("init: ... started service 'surfaceflinger' has pid 671\r\n{COMPLETE}"),
        );
        let next = first.replace(CREATE, REOPEN);
        let check = |log: &str, previous| {
            std::fs::write(serial.path(), log).unwrap();
            check_import(serial.path(), previous)
        };
        let id = check(&first, None).unwrap();
        assert_eq!(id, UUID);
        assert_eq!(check(&next, Some(&id)).unwrap(), UUID);
        assert!(check(&first, Some(&id)).is_err());
        assert!(check(&next, None).is_err());
        for (old, new) in [
            ("target=/metadata,", "target=/other,"),
            ("target=/cache,", "target=/other,"),
            ("type=vfat)=0: Success", "type=vfat)=-1: Invalid argument"),
            (REOPEN, "mountFstab /dev/block/vdc /data false"),
            (
                REOPEN,
                "mountFstab /dev/block/vdb /data false\ninit: vdc call failed",
            ),
            (
                REOPEN,
                "encryptFstab /dev/block/vdb /data true ext4 false 0\ninit: Calling: /system/bin/vdc cryptfs mountFstab /dev/block/vdb /data false",
            ),
            ("userdata: clean,", "userdata: errors,"),
            (UUID, "12345678-89ab-cdef-0123-456789abcdef"),
            (" r/w ", " ro "),
            (" and succeeded", " and failed"),
        ] {
            let broken = next.replace(old, new);
            assert!(
                check(&format!("{next}\n{broken}"), Some(&id)).is_err(),
                "{old}"
            );
        }
    }
}
