//! Per-user, side-by-side installation. Publish one desktop file only after
//! the GUI, worker and any site-specific activator are durably in place.
//! Menu updates never start Android. The opt-in local build also carries
//! a sealed input for an independent first-time administrator operation.
use super::{Lock, Source, activation::session_binary};
use anyhow::{Context, Result, bail, ensure};
use rustix::{fs::OFlags, process::getuid};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;

const ID: &str = "io.github.pluseight8.TapShift";
const CHANGED: &str = "Ярлык или файлы установки были изменены. Переключение отменено.";
const APP: &str = "tapshift";
const WORKER: Option<&str> = option_env!("TAPSHIFT_SESSION_SHA256");
const LOCAL: Option<&str> = option_env!("TAPSHIFT_LOCAL_SHA256");
const KIT_ERROR: &str = "Локальный комплект Android не прошёл проверку. Распакуйте сборку целиком.";
const MAX_RECORD: u64 = 64 * 1024;

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn local_archive(dir: &Path, pin: &str) -> Result<(String, Vec<u8>)> {
    ensure!(digest(pin), KIT_ERROR);
    let name = format!("Android-{}.tar.gz", &pin[..16]);
    let bytes = read(&dir.join(&name), 32 << 20)?.context(KIT_ERROR)?;
    ensure!(!bytes.is_empty() && hash(&bytes) == pin, KIT_ERROR);
    Ok((name, bytes))
}

pub fn can_prepare(source: &Source) -> bool {
    LOCAL.is_some() && WORKER.is_some() && source.unconfigured()
}

/// This operation requires a dedicated, initialized Waydroid host. The
/// private package has no Google software, account state or system image.
pub(super) fn prepare(source: &Source) -> Result<()> {
    ensure!(
        can_prepare(source),
        "Профиль Android уже существует. Подготовка отменена."
    );
    let pin = LOCAL.context(KIT_ERROR)?;
    let exe = env::current_exe()?;
    session_binary(exe.clone(), WORKER)?;
    let (_, bytes) = local_archive(exe.parent().context(KIT_ERROR)?, pin)?;
    let mut archive = tempfile::tempfile()?;
    archive.write_all(&bytes)?;
    drop(bytes);
    archive.rewind()?;
    let result = Command::new("/usr/bin/pkexec")
        .args([
            "--disable-internal-agent",
            "/usr/bin/bash",
            "--noprofile",
            "--norc",
            "-c",
            include_str!("../../packaging/linux/initialise.sh"),
            "TapShift",
            pin,
            &getuid().as_raw().to_string(),
        ])
        .stdin(Stdio::from(archive))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/")
        .status()
        .context("Не удалось вызвать системную авторизацию.")?;
    match result.code() {
        Some(0) => Ok(()),
        Some(11) => bail!("Нужна система с Waydroid 1.6.3 и SELinux Enforcing."),
        Some(12) => bail!("Уже существует профиль TapShift. Его данные сохранены."),
        Some(13) => bail!(KIT_ERROR),
        Some(14) => bail!("Проверьте совместимость установленных образов Waydroid со слоем ARM64."),
        Some(15) => bail!("Waydroid занят. Завершите текущий сеанс и повторите подготовку."),
        Some(17) => {
            bail!("Не удалось возобновить штатную службу Waydroid. Проверьте её состояние.")
        }
        Some(126) => bail!("Подготовка Android отменена."),
        Some(127) => bail!("Система не подтвердила права администратора."),
        _ => bail!("Не удалось подготовить профиль. Проверьте состояние Waydroid."),
    }
}

fn data() -> Result<PathBuf> {
    ensure!(
        !getuid().is_root(),
        "Установите TapShift от обычного пользователя."
    );
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
        .context("Не найден каталог пользователя.")
}

fn owned_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == getuid().as_raw() && m.mode() & 0o022 == 0,
        CHANGED
    );
    Ok(())
}

fn read(path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    ensure!(m.is_file() && m.len() <= max, CHANGED);
    let mut bytes = vec![];
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == m.len(), CHANGED);
    Ok(Some(bytes))
}

fn write(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let parent = path.parent().context(CHANGED)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(content)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

struct Menu {
    root: PathBuf,
    entry: PathBuf,
    current: Option<Vec<u8>>,
    _lock: Lock,
}

impl Menu {
    fn new(base: &Path) -> Result<Self> {
        let home = base.join("TapShift");
        let root = home.join("desktop");
        let apps = base.join("applications");
        for dir in [base, &home, &root, &apps, &root.join("history")] {
            owned_dir(dir)?;
        }
        let lock = Lock::acquire(root.join("install.lock"), "Установка TapShift уже идёт.")?;
        let entry = apps.join(format!("{ID}.desktop"));
        let current = read(&entry, MAX_RECORD)?;
        Ok(Self {
            root,
            entry,
            current,
            _lock: lock,
        })
    }

    fn keep(&self, bytes: &[u8]) -> Result<String> {
        let id = hash(bytes);
        let file = self.root.join("history").join(&id);
        if let Some(saved) = read(&file, MAX_RECORD)? {
            ensure!(saved == bytes, CHANGED);
        } else {
            write(&file, bytes, 0o600)?;
        }
        Ok(id)
    }

    fn managed(&self) -> Result<Option<&str>> {
        let Some(bytes) = &self.current else {
            return Ok(None);
        };
        let record = self.root.join("history").join(hash(bytes));
        if read(&record, MAX_RECORD)?.as_ref() != Some(bytes) {
            return Ok(None);
        }
        Ok(std::str::from_utf8(bytes)
            .ok()
            .filter(|s| s.starts_with("[Desktop Entry]\nX-TapShift-Revision=")))
    }

    fn swap(&self, next: Option<&[u8]>) -> Result<()> {
        ensure!(read(&self.entry, MAX_RECORD)? == self.current, CHANGED);
        if let Some(bytes) = next {
            write(&self.entry, bytes, 0o644)?;
        } else {
            fs::remove_file(&self.entry)?;
            File::open(self.entry.parent().context(CHANGED)?)?.sync_all()?;
        }
        Ok(())
    }

    fn rollback(&self) -> Result<&'static str> {
        let current = self
            .managed()?
            .context("В меню нет установки TapShift с доступным откатом.")?;
        let id = field(current, "X-TapShift-Previous=")?;
        if id == "none" {
            self.swap(None)?;
            return Ok("Ярлык TapShift убран из меню. Файлы и настройки сохранены.");
        }
        ensure!(digest(id), CHANGED);
        let old = read(&self.root.join("history").join(id), MAX_RECORD)?.context(CHANGED)?;
        ensure!(hash(&old) == id, CHANGED);
        if let Ok(text) = std::str::from_utf8(&old)
            && text.starts_with("[Desktop Entry]\nX-TapShift-Revision=")
        {
            let rev = field(text, "X-TapShift-Revision=")?;
            ensure!(digest(rev), CHANGED);
            verify(&self.root.join(rev), rev)?;
        }
        self.swap(Some(&old))?;
        Ok("Предыдущий ярлык TapShift восстановлен. Данные Android сохранены.")
    }

    fn publish(&self, bundle: &Bundle, replace: bool) -> Result<&'static str> {
        let current = self.managed()?;
        ensure!(
            self.current.is_none() || current.is_some() || replace,
            "В меню уже есть другой ярлык TapShift. Для его замены с резервной копией используйте install --replace."
        );
        let sums = bundle.manifest();
        let rev = hash(sums.as_bytes());
        let target = self.root.join(&rev);
        if !target.try_exists()? {
            let dir = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(&self.root)?;
            for (file, bytes) in &bundle.files {
                let mode = if file.starts_with("tapshift") {
                    0o700
                } else {
                    0o600
                };
                write(&dir.path().join(file), bytes, mode)?;
            }
            write(&dir.path().join("SHA256SUMS"), sums.as_bytes(), 0o600)?;
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                dir.path(),
                rustix::fs::CWD,
                &target,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
            File::open(&self.root)?.sync_all()?;
        }
        verify(&target, &rev)?;
        if current.is_some_and(|text| field(text, "X-TapShift-Revision=").ok() == Some(&rev)) {
            return Ok("В меню уже установлена эта сборка TapShift.");
        }
        let previous = match &self.current {
            Some(data) => self.keep(data)?,
            None => "none".into(),
        };
        let path = target.to_str().context(CHANGED)?;
        ensure!(
            !path.contains(['\n', '\r', '"', '\\', '$', '\x60'])
                && !path.contains(char::is_control),
            "Для ярлыка нужен обычный путь к каталогу приложений."
        );
        let exec = path.replace('%', "%%");
        let params = &bundle.arguments;
        let entry = format!(
            "[Desktop Entry]\nX-TapShift-Revision={rev}\nX-TapShift-Previous={previous}\nX-TapShift-Profile={params}\nType=Application\nName=TapShift\nComment=Google Play and Brawl Stars\nComment[ru]=Google Play и Brawl Stars\nExec=\"{exec}/tapshift\"{params}\nIcon={path}/{ID}.png\nStartupWMClass={ID}\nTerminal=false\nCategories=Game;\n"
        );
        self.keep(entry.as_bytes())?;
        self.swap(Some(entry.as_bytes()))?;
        Ok("TapShift добавлен в меню приложений.")
    }
}

fn field<'a>(text: &'a str, key: &str) -> Result<&'a str> {
    text.lines()
        .find_map(|s| s.strip_prefix(key))
        .context(CHANGED)
}

fn verify(dir: &Path, rev: &str) -> Result<()> {
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == getuid().as_raw() && m.mode() & 0o077 == 0,
        CHANGED
    );
    let sums = read(&dir.join("SHA256SUMS"), MAX_RECORD)?.context(CHANGED)?;
    ensure!(hash(&sums) == rev, CHANGED);
    for line in std::str::from_utf8(&sums)?.lines() {
        let (expected, name) = line.split_once("  ").context(CHANGED)?;
        ensure!(!name.contains('/') && digest(expected), CHANGED);
        let path = dir.join(name);
        let contents = read(&path, 64 << 20)?.context(CHANGED)?;
        ensure!(hash(&contents) == expected, CHANGED);
        if name.starts_with("tapshift") {
            ensure!(path.symlink_metadata()?.mode() & 0o7777 == 0o700, CHANGED);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Bundle {
    files: BTreeMap<String, Vec<u8>>,
    arguments: String,
}

impl Bundle {
    fn manifest(&self) -> String {
        self.files
            .iter()
            .map(|(name, bytes)| format!("{}  {name}\n", hash(bytes)))
            .collect()
    }

    fn helper(&mut self, source: &Source, folder: &Path) -> Result<()> {
        if let Some(([session, key, digest], bytes)) = source.install_helper(folder)? {
            self.arguments = format!(" --temporary-profile {session} {key} {digest}");
            self.files
                .insert(format!("prepare-{}.sh", &digest[..16]), bytes);
        }
        Ok(())
    }

    fn inherit(&mut self, menu: &Menu) -> Result<()> {
        if self.arguments.is_empty()
            && let Some(text) = menu.managed()?
        {
            let args = field(text, "X-TapShift-Profile=")?;
            if !args.is_empty() {
                let fields: Vec<_> = args.split_ascii_whitespace().collect();
                let ["--temporary-profile", session, signer, digest_id] = fields.as_slice() else {
                    bail!(CHANGED)
                };
                let rev = field(text, "X-TapShift-Revision=")?;
                ensure!(digest(rev), CHANGED);
                let old = Source::temporary(session, signer, digest_id)?;
                self.helper(&old, &menu.root.join(rev))?;
                ensure!(args == self.arguments, CHANGED);
            }
        }
        Ok(())
    }

    fn load(source: &Source, menu: &Menu) -> Result<Self> {
        let exe = env::current_exe()?;
        let dir = exe.parent().context(CHANGED)?;
        let sha = WORKER.context("Для установки соберите полный комплект Linux.")?;
        let worker = session_binary(exe.clone(), Some(sha))?;
        let mut bundle = Self::default();
        let gui = fs::read("/proc/self/exe")?;
        bundle.files.insert(APP.into(), gui);
        let service = read(&worker, 64 << 20)?.context(CHANGED)?;
        ensure!(hash(&service) == sha, CHANGED);
        bundle
            .files
            .insert(format!("tapshift-session-{}", &sha[..16]), service);
        bundle.files.insert(
            format!("{ID}.png"),
            include_bytes!("../../packaging/linux/io.github.pluseight8.TapShift.png").to_vec(),
        );
        bundle
            .files
            .insert("LICENSE".into(), include_bytes!("../../LICENSE").to_vec());
        bundle.files.insert(
            "THIRD-PARTY.txt".into(),
            include_bytes!("../../packaging/THIRD-PARTY.txt").to_vec(),
        );
        if let Some(pin) = LOCAL {
            let (name, bytes) = local_archive(dir, pin)?;
            bundle.files.insert(name, bytes);
        }
        bundle.helper(source, dir)?;
        // An update from an archive keeps the existing verified activator.
        // Never fall back to another Android data directory on upgrade.
        bundle.inherit(menu)?;
        Ok(bundle)
    }
}

pub fn install(source: &Source, replace: bool) -> Result<&'static str> {
    let menu = Menu::new(&data()?)?;
    let bundle = Bundle::load(source, &menu)?;
    menu.publish(&bundle, replace)
}

pub fn rollback() -> Result<&'static str> {
    Menu::new(&data()?)?.rollback()
}

pub fn installed() -> bool {
    WORKER.is_some()
        && data().is_ok_and(|base| {
            let root = base.join("TapShift/desktop");
            env::current_exe().is_ok_and(|exe| exe.starts_with(root.canonicalize().unwrap_or(root)))
        })
}

pub fn portable() -> bool {
    WORKER.is_some() && !installed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn optional_profile_is_pinned_before_install_or_system_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let content = b"checked components";
        let pin = hash(content);
        let name = format!("Android-{}.tar.gz", &pin[..16]);
        let archive = dir.path().join(&name);
        assert!(local_archive(dir.path(), "other").is_err());
        assert!(local_archive(dir.path(), &pin).is_err());
        fs::write(&archive, content).unwrap();
        assert_eq!(
            local_archive(dir.path(), &pin).unwrap(),
            (name, content.to_vec())
        );
        fs::write(&archive, b"different contents").unwrap();
        assert!(local_archive(dir.path(), &pin).is_err());
        let other = dir.path().join("other");
        fs::write(&other, content).unwrap();
        fs::remove_file(&archive).unwrap();
        symlink(other, archive).unwrap();
        assert!(local_archive(dir.path(), &pin).is_err());
    }

    fn package(bytes: &[u8]) -> Bundle {
        let mut b = Bundle::default();
        b.files.insert(APP.into(), bytes.to_vec());
        b
    }

    #[test]
    fn reversible_install_and_upgrade_across_paths_with_spaces() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Игры 100%");
        let one = package(b"first");
        let two = package(b"second");
        let menu = || Menu::new(&root).unwrap();
        menu().publish(&one, false).unwrap();
        let original = menu().current.unwrap();
        assert!(
            std::str::from_utf8(&original)
                .unwrap()
                .contains("/Игры 100%%/")
        );
        menu().publish(&one, false).unwrap();
        assert_eq!(menu().current.unwrap(), original);
        menu().publish(&two, false).unwrap();
        assert_ne!(menu().current.unwrap(), original);
        menu().rollback().unwrap();
        assert_eq!(menu().current.unwrap(), original);
        menu().rollback().unwrap();
        assert!(menu().current.is_none());
        assert!(menu().rollback().is_err());
    }

    #[test]
    fn forked_descriptor_does_not_extend_a_finished_install() {
        let tmp = tempfile::tempdir().unwrap();
        let first = Menu::new(tmp.path()).unwrap();
        let inherited = first._lock.0.try_clone().unwrap();
        assert!(Menu::new(tmp.path()).is_err());
        drop(first);
        let second = Menu::new(tmp.path()).unwrap();
        drop(inherited);
        assert!(Menu::new(tmp.path()).is_err());
        drop(second);
    }

    #[test]
    fn refuses_concurrent_install_symlinks_and_changed_desktop() {
        let tmp = tempfile::tempdir().unwrap();
        let menu = || Menu::new(tmp.path()).unwrap();
        let first = menu();
        let entry = first.entry.clone();
        assert!(Menu::new(tmp.path()).is_err());
        let a = package(b"one");
        fs::write(&entry, b"old entry").unwrap();
        assert!(first.publish(&a, true).is_err());
        drop(first);
        assert!(menu().publish(&a, false).is_err());
        menu().publish(&a, true).unwrap();
        menu().rollback().unwrap();
        assert_eq!(fs::read(&entry).unwrap(), b"old entry");
        menu().publish(&a, true).unwrap();
        fs::write(&entry, b"my edits").unwrap();
        assert!(menu().rollback().is_err());
        fs::rename(&entry, entry.with_extension("other")).unwrap();
        symlink(entry.with_extension("other"), &entry).unwrap();
        assert!(Menu::new(tmp.path()).is_err());
    }

    #[test]
    fn incomplete_snapshot_cannot_replace_the_active_installation() {
        let tmp = tempfile::tempdir().unwrap();
        let menu = || Menu::new(tmp.path()).unwrap();
        let a = package(b"one");
        menu().publish(&a, false).unwrap();
        let path = menu().root.join(hash(a.manifest().as_bytes())).join(APP);
        menu().publish(&package(b"two"), false).unwrap();
        let current = menu().current;
        fs::write(&path, "damaged").unwrap();
        assert!(menu().rollback().is_err());
        assert!(menu().publish(&a, false).is_err());
        assert_eq!(menu().current, current);
    }

    #[test]
    fn retains_local_profile_only_with_an_intact_activator() {
        if getuid().is_root() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let menu = || Menu::new(dir).unwrap();
        let mut old = package(b"old");
        let script = b"exit 11";
        let sum = hash(script);
        let name = format!("prepare-{}.sh", &sum[..16]);
        write(&dir.join(&name), script, 0o600).unwrap();
        let source = Source::temporary("session.Ab123456", &"12".repeat(32), &sum).unwrap();
        old.helper(&source, dir).unwrap();
        menu().publish(&old, false).unwrap();
        let mut new = package(b"new");
        new.inherit(&menu()).unwrap();
        assert_eq!(new.arguments, old.arguments);
        assert_eq!(new.files[&name], script);
        let saved = menu().root.join(hash(old.manifest().as_bytes())).join(name);
        fs::write(saved, b"exit 0").unwrap();
        assert!(package(b"new").inherit(&menu()).is_err());
    }
}
