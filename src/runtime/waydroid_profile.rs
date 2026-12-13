//! Stage a verified Waydroid layer and request activation of a profile
//! provisioned by the administrator. The desktop never installs a service.
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, openat, renameat_with};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt, PermissionsExt},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Raw images, not OTA ZIP digests. Both are part of the tested product.
// A matching CPU architecture alone isn't enough to replace flattened ART.
const IMAGES: [(&str, u64, &str); 2] = [
    (
        "system.img",
        2_582_528_000,
        "be76fbdf8407c5e827a034059daf31f3b847bad296ef8369e9d00278831941f6",
    ),
    (
        "vendor.img",
        562_388_992,
        "c49c75c0e703bac7f1495e6db0e9232390a6539b3d732999dd601c63cb01bdd3",
    ),
];

// Waydroid writes these to waydroid_base.prop at initialization. The bridge
// supports ARM64 libraries. Standalone guest executables and ARM32 are off.
const CONFIG: &str = "[waydroid]
mount_overlays = True
auto_adb = False

[properties]
ro.enable.native.bridge.exec64 = 0
ro.enable.native.bridge.exec = 0
ro.product.cpu.abilist = x86_64,arm64-v8a,x86
ro.product.cpu.abilist32 = x86
ro.product.cpu.abilist64 = x86_64,arm64-v8a
ro.dalvik.vm.native.bridge = libberberis_arm64.so
ro.dalvik.vm.isa.arm64 = x86_64
ro.berberis.flags = android-mmap-noreserve
";

fn image_matches(dir: &File, name: &str, size: u64, digest: &str) -> io::Result<bool> {
    let fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != size {
        return Ok(false);
    }
    let mut sha = Sha256::new();
    let mut input = file.take(size + 1);
    let mut buf = vec![0; 256 * 1024];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(input.limit() == 1 && format!("{:x}", sha.finalize()) == digest)
}

fn check_images(images: &Path) -> Result<(), String> {
    let dir = File::from(
        open(
            images,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| format!("Не удалось открыть каталог образов Waydroid. {e}"))?,
    );
    for (name, len, digest) in IMAGES {
        if !image_matches(&dir, name, len, digest)
            .map_err(|e| format!("Не удалось проверить {name}. {e}"))?
        {
            return Err(format!(
                "{name} отличается от проверенного образа Waydroid 13. Требуется совместимая сборка ART и Native Bridge."
            ));
        }
    }
    Ok(())
}

fn virtio_gpu(uevent: &str) -> bool {
    uevent.lines().any(|line| line == "DRIVER=virtio-pci")
        && uevent.lines().any(|line| line == "PCI_ID=1AF4:1050")
}

fn single_virtio_gpu() -> bool {
    let Ok(nodes) = fs::read_dir("/dev/dri") else {
        return false;
    };
    let mut devices = nodes.filter(|n| match n {
        Ok(e) => e.file_name().as_encoded_bytes().starts_with(b"renderD"),
        Err(_) => true,
    });
    let Some(Ok(node)) = devices.next() else {
        return false;
    };
    devices.next().is_none()
        && fs::read_to_string(
            Path::new("/sys/class/drm")
                .join(node.file_name())
                .join("device/uevent"),
        )
        .is_ok_and(|s| virtio_gpu(&s))
}

fn write_config(work: &Path) -> io::Result<()> {
    let mut file = File::create_new(work.join("waydroid.cfg"))?;
    file.write_all(CONFIG.as_bytes())?;
    // Waydroid 1.6.3 detects xe and i915 itself but doesn't map virtio-pci
    // to Mesa's virtio Vulkan HAL. Never force Venus on a physical GPU.
    if single_virtio_gpu() {
        file.write_all(b"ro.hardware.vulkan = virtio\n")?;
    }
    file.sync_all()
}

fn publish(work: tempfile::TempDir, destination: &Path) -> io::Result<()> {
    File::open(work.path())?.sync_all()?;
    let parent = File::open(destination.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    renameat_with(CWD, work.path(), CWD, destination, RenameFlags::NOREPLACE)?;
    let _ = work.keep();
    parent.sync_all()
}

fn compatible_cpu() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("sse4.2") && std::is_x86_feature_detected!("cmpxchg16b")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

fn protected_directory(dest: &Path, root: &Path) -> bool {
    dest.starts_with(root) || root.canonicalize().is_ok_and(|r| dest.starts_with(r))
}

fn in_user_profile(dest: &Path) -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    [home.map(|h| h.join(".local/share")), data]
        .into_iter()
        .flatten()
        .any(|p| protected_directory(dest, &p.join("waydroid")))
}

// systemd owns and removes this directory with the transient container.
// Only Waydroid children inherit the selected XDG path. Never redirect the
// desktop, the launcher settings or an existing Android installation.
const SESSION: &str = "/run/tapshift-waydroid-a13";
const BASE: &str = "/var/lib/tapshift-a13";
const SELECTED: &str = "/etc/tapshift-waydroid-a13";
const ACTIVATE: &str = "/run/tapshift-waydroid-a13.sock";
const INVALID: &str =
    "Не удалось подтвердить отдельный профиль Waydroid для текущего пользователя.";

fn data_path(base: &Path, path: &Path, uid: u32) -> bool {
    let Some(profile) = path.parent() else {
        return false;
    };
    let Some(id) = profile
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("session."))
    else {
        return false;
    };
    profile.parent() == Some(base)
        && id.len() == 8
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
        && path == profile.join("user")
        && path.canonicalize().is_ok_and(|p| p == path)
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o777 == 0o700)
}

fn selected() -> Result<Option<PathBuf>, String> {
    let binding = Path::new(SELECTED);
    match binding.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_symlink() && m.uid() == 0 => (),
        _ => return Err(INVALID.into()),
    }
    let path = binding.read_link().map_err(|_| INVALID)?;
    if !data_path(Path::new(BASE), &path, super::lifecycle::uid()?) {
        return Err(INVALID.into());
    }
    Ok(Some(path))
}

fn running() -> Result<Option<PathBuf>, String> {
    let dir = Path::new(SESSION);
    match dir.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0 => (),
        _ => return Err(INVALID.into()),
    }
    let path = dir.join("data").read_link().map_err(|_| INVALID)?;
    if !data_path(Path::new(BASE), &path, super::lifecycle::uid()?) {
        return Err(INVALID.into());
    }
    Ok(Some(path))
}

#[derive(Debug, PartialEq)]
enum Profile {
    Stock,
    Dormant(PathBuf),
    Active(PathBuf),
}

fn resolve(expected: Option<PathBuf>, active: Option<PathBuf>) -> Result<Profile, String> {
    match (expected, active) {
        (None, None) => Ok(Profile::Stock),
        (Some(path), None) => Ok(Profile::Dormant(path)),
        (Some(path), Some(current)) if path != current => Err(INVALID.into()),
        (_, Some(path)) => Ok(Profile::Active(path)),
    }
}

pub(super) fn dormant() -> Result<bool, String> {
    Ok(matches!(
        resolve(selected()?, running()?)?,
        Profile::Dormant(_)
    ))
}

pub(crate) fn experimental() -> bool {
    Path::new(SELECTED).is_symlink() || Path::new(SESSION).is_dir()
}

// Only an administrator-provisioned Android layer can select an entry point.
// Neither the launcher list nor a file under the user's home is a trust root.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EntryPoints {
    home: PathBuf,
    signer: String,
}

impl EntryPoints {
    pub(super) fn package(&self, game: bool) -> String {
        let target = if game { "game" } else { "play" };
        format!("io.tapshift.{target}.c{}", self.signer)
    }

    pub(super) fn require_active(&self) -> Result<(), String> {
        if active_data_home()?.as_ref() != Some(&self.home)
            || entry_points()?.as_ref() != Some(self)
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

fn read_signer(dir: &Path, records: usize, uid: u32) -> Result<Option<String>, String> {
    let path = dir.join("actions");
    let file = match open(
        &path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(_) => return Err(INVALID.into()),
    };
    for path in dir.ancestors() {
        let parent = path.symlink_metadata().map_err(|_| INVALID)?;
        if !parent.is_dir() || parent.uid() != uid || parent.mode() & 0o022 != 0 {
            return Err(INVALID.into());
        }
        if !path.starts_with(BASE) || path == Path::new(BASE) {
            break;
        }
    }
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o022 != 0
        || metadata.len() != (65 * records) as u64
        || dir.canonicalize().as_deref().ok() != Some(dir)
    {
        return Err(INVALID.into());
    }
    let mut bytes = vec![0u8; 65 * records];
    (&file).read_exact(&mut bytes).map_err(|_| INVALID)?;
    for line in bytes.as_chunks::<65>().0 {
        if line[64] != b'\n'
            || !line[..64]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        {
            return Err(INVALID.into());
        }
    }
    Ok(Some(String::from_utf8_lossy(&bytes[..64]).into_owned()))
}

pub(crate) fn entry_points() -> Result<Option<EntryPoints>, String> {
    let (home, signer) = match resolve(selected()?, running()?)? {
        Profile::Stock => return Ok(None),
        Profile::Dormant(home) => (
            home,
            read_signer(&Path::new(BASE).join("bin/launchers"), 3, 0)?,
        ),
        Profile::Active(home) => (home, read_signer(Path::new(SESSION), 1, 0)?),
    };
    Ok(signer.map(|signer| EntryPoints { home, signer }))
}

pub(super) fn active_data_home() -> Result<Option<PathBuf>, String> {
    match resolve(selected()?, running()?)? {
        Profile::Stock => Ok(None),
        Profile::Active(path) => Ok(Some(path)),
        Profile::Dormant(_) => {
            Err("Отдельный профиль Waydroid остановлен. Повторите запуск.".into())
        }
    }
}

// Connecting to the administrator-installed systemd socket is the entire
// request. No arguments, commands or paths are accepted from the desktop.
pub(super) fn activate(
    deadline: Instant,
    check: &impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let Profile::Dormant(expected) = resolve(selected()?, running()?)? else {
        return Ok(());
    };
    super::lifecycle::require_wayland()?;
    let uid = super::lifecycle::uid()?;
    let socket = Path::new(ACTIVATE);
    let unavailable = "Служба отдельного профиля ARM64 недоступна. TapShift отменил запуск.";
    if !socket
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket() && m.uid() == uid && m.mode() & 0o777 == 0o600)
    {
        return Err(unavailable.into());
    }
    check()?;
    let mut stream = UnixStream::connect(socket).map_err(|_| unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(|_| unavailable)?;
    let mut buffer = [0; 128];
    loop {
        check()?;
        if Instant::now() >= deadline {
            return Err("Истекло время запуска отдельного профиля ARM64.".into());
        }
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(unavailable.into()),
        }
    }
    check()?;
    if running()?.as_ref() != Some(&expected) || selected()?.as_ref() != Some(&expected) {
        return Err("Не удалось запустить профиль ARM64. Проверьте, свободна ли служба Waydroid и подходят ли образы Android.".into());
    }
    Ok(())
}

pub(crate) fn prepare(images: &Path, layer: &Path, output: &Path) -> Result<String, String> {
    if !compatible_cpu() {
        return Err("Мост Waydroid 13 требует x86-64 с SSE4.2 и CMPXCHG16B.".into());
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = parent
        .canonicalize()
        .map_err(|e| format!("Нужна существующая родительская папка. {e}"))?;
    let dest = dir.join(output.file_name().ok_or("Укажите имя нового каталога.")?);
    if in_user_profile(&dest)
        || dest.symlink_metadata().is_ok()
        || [Path::new("/var/lib/waydroid"), images, layer]
            .iter()
            .any(|p| protected_directory(&dest, p))
    {
        return Err(
            "Нужен новый каталог вне действующей установки, образов и исходной сборки.".into(),
        );
    }
    check_images(images)?;
    let work = tempfile::Builder::new()
        .prefix(".tapshift-waydroid-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&dir)
        .map_err(|e| format!("Не удалось создать временный каталог. {e}"))?;
    super::waydroid_layer::stage(layer, work.path())?;
    write_config(work.path())
        .map_err(|e| format!("Не удалось сохранить конфигурацию Waydroid. {e}"))?;
    publish(work, &dest)
        .map_err(|e| format!("Не удалось сохранить новый каталог Waydroid. {e}"))?;
    Ok(format!(
        "Подготовлен каталог Waydroid 13 с мостом ARM64 в {}. Системная служба и данные Android не изменены.",
        dest.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn android_entry_points_are_bound_to_the_system_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let marker = dir.join("actions");
        let uid = dir.metadata().unwrap().uid();
        let read = || read_signer(&dir, 1, uid);
        assert_eq!(read().unwrap(), None);
        let digest = "d1".repeat(32);
        let line = format!("{digest}\n");
        fs::write(&marker, line.repeat(3)).unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read().is_err());
        let signer = read_signer(&dir, 3, uid).unwrap().unwrap();
        let points = EntryPoints {
            home: dir.clone(),
            signer,
        };
        assert_eq!(points.package(true), format!("io.tapshift.game.c{digest}"));
        assert_eq!(points.package(false), format!("io.tapshift.play.c{digest}"));
        assert!(points.package(true).len() < 92);
        for bad in [
            line.to_ascii_uppercase(),
            line.replace('1', "."),
            format!("{digest} "),
        ] {
            fs::write(&marker, bad).unwrap();
            assert!(read().is_err());
        }
        fs::write(&marker, line).unwrap();
        assert_eq!(read().unwrap(), Some(digest));
        assert!(read_signer(&dir, 1, uid ^ 1).is_err());
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read().is_err());
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(&marker, dir.join("copy")).unwrap();
        symlink("copy", &marker).unwrap();
        assert!(read().is_err());
    }

    #[test]
    fn a_bound_profile_cannot_fall_back_to_stock_or_another_profile() {
        let a = PathBuf::from("a");
        let b = PathBuf::from("b");
        assert_eq!(resolve(None, None).unwrap(), Profile::Stock);
        assert_eq!(
            resolve(Some(a.clone()), None).unwrap(),
            Profile::Dormant(a.clone())
        );
        assert_eq!(
            resolve(None, Some(b.clone())).unwrap(),
            Profile::Active(b.clone())
        );
        assert_eq!(
            resolve(Some(a.clone()), Some(a.clone())).unwrap(),
            Profile::Active(a.clone())
        );
        assert!(resolve(Some(a), Some(b)).is_err());
    }

    #[test]
    fn checks_image_contents_and_type() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = File::open(tmp.path()).unwrap();
        let path = tmp.path().join("file");
        let digest = format!("{:x}", Sha256::digest(b"abc"));
        fs::write(&path, "abc").unwrap();
        assert!(image_matches(&dir, "file", 3, &digest).unwrap());
        symlink(&path, tmp.path().join("link")).unwrap();
        assert!(image_matches(&dir, "link", 3, &digest).is_err());
        fs::write(&path, "def").unwrap();
        assert!(!image_matches(&dir, "file", 3, &digest).unwrap());
        assert!(!image_matches(&dir, "file", 4, &digest).unwrap());
    }

    #[test]
    fn publishing_never_replaces_even_an_empty_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir_in(tmp.path()).unwrap();
        let dest = tmp.path().join("output");
        fs::create_dir(&dest).unwrap();
        let staging = work.path().to_owned();
        assert!(publish(work, &dest).is_err());
        assert!(!staging.exists());
        assert!(dest.is_dir());
    }

    #[test]
    fn protects_the_real_data_path_behind_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("waydroid");
        let data = dir.path().join("real");
        fs::create_dir(&data).unwrap();
        symlink(&data, &link).unwrap();
        assert!(protected_directory(&data.join("child"), &link));
        assert!(!protected_directory(&dir.path().join("sibling"), &link));
    }

    #[test]
    fn profile_selection_requires_exact_path_owner_and_private_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let user = base.join("session.K2iX4xTF/user");
        fs::create_dir_all(&user).unwrap();
        fs::set_permissions(&user, fs::Permissions::from_mode(0o700)).unwrap();
        let uid = fs::metadata(&user).unwrap().uid();
        assert!(data_path(&base, &user, uid));
        assert!(!data_path(&base, &user, uid.wrapping_add(1)));
        assert!(!data_path(&base, &user.join("../user"), uid));
        symlink(user.parent().unwrap(), base.join("session.11111111")).unwrap();
        assert!(!data_path(&base, &base.join("session.11111111/user"), uid));
        fs::set_permissions(&user, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!data_path(&base, &user, uid));
    }

    #[test]
    fn only_a_virtio_graphics_device_gets_the_venus_override() {
        assert!(virtio_gpu("DRIVER=virtio-pci\nPCI_ID=1AF4:1050\n"));
        assert!(!virtio_gpu("DRIVER=xe\nPCI_ID=8086:B080\n"));
        assert!(!virtio_gpu("DRIVER=virtio-pci\nPCI_ID=1AF4:1041\n"));
    }
}
