//! The local system service owns Android and chooses exactly one data directory.
//! Only a user action can connect to its activation socket. No path is sent.
use crate::Destination;
use anyhow::{Context, Result, ensure};
use rustix::{fs::OFlags, process::getuid};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const BASE: &str = "/var/lib/tapshift-a13";
const ACTIVE: &str = "/run/tapshift-waydroid-a13";
const CONNECTION: &str = "/run/tapshift-waydroid-a13.sock";
const SELECTOR: &str = "/etc/tapshift-waydroid-a13";
const BAD: &str = "Не удалось подтвердить системный профиль TapShift.";
const UNAVAILABLE: &str =
    "Профиль Android не подключён. Нужен подготовленный профиль Waydroid с Google Play и ARM64.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub home: PathBuf,
    signer: String,
}

#[derive(Debug)]
pub(super) struct Profile {
    pub identity: Identity,
    pub active: bool,
    pub panel: Panel,
}

// Earlier supervisors pin the compositor socket directly. Updated ones
// reserve a single host relay name for the detected physical panel.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Panel {
    None,
    Direct,
    Relay(String),
}

impl Panel {
    fn parse(value: &str) -> Result<Self> {
        if value.is_empty() {
            return Ok(Self::Direct);
        }
        let name = value.strip_suffix('\n').context(BAD)?;
        ensure!(super::relay::foreground::valid_name(name), BAD);
        Ok(Self::Relay(name.to_owned()))
    }
}

/// Existing temporary installations have a local supervisor instead of
/// the system socket. Use it only when the owner explicitly selected that
/// installation. Never search PATH, read a command from the settings file,
/// or exchange a session, signing key or data directory for a different one.
#[derive(Clone, Debug, Default)]
pub struct Source(Option<Temporary>);

#[derive(Clone, Debug)]
struct Temporary {
    identity: Identity,
    digest: String,
}

impl Source {
    #[cfg(feature = "desktop")]
    pub(super) fn unconfigured(&self) -> bool {
        self.0.is_none()
            && !getuid().is_root()
            && [BASE, SELECTOR, ACTIVE, CONNECTION]
                .iter()
                .all(|path| matches!(stat(Path::new(path)), Ok(None)))
    }

    #[cfg(feature = "desktop")]
    pub(super) fn can_reopen(&self, identity: &Identity) -> Result<bool> {
        if let Some(selected) = selection(Path::new(SELECTOR))? {
            return Ok(selected == identity.home
                && stat(Path::new(CONNECTION))?.is_some_and(|s| {
                    s.file_type().is_socket()
                        && s.uid() == getuid().as_raw()
                        && s.mode() & 0o777 == 0o600
                }));
        }
        Ok(self
            .0
            .as_ref()
            .is_some_and(|local| local.identity == *identity && local.script().is_ok()))
    }

    pub fn temporary(session: &str, signing_key: &str, digest: &str) -> Result<Self> {
        let home = Path::new(BASE).join(session).join("user");
        ensure!(
            valid_home(&home) && session.len() == 16 && !getuid().is_root(),
            BAD
        );
        Ok(Self(Some(Temporary {
            identity: Identity {
                home,
                signer: signer(&format!("{signing_key}\n"), 1)?,
            },
            digest: signer(&format!("{digest}\n"), 1)?,
        })))
    }

    #[cfg(feature = "desktop")]
    pub(super) fn install_helper(
        &self,
        directory: &Path,
    ) -> Result<Option<([String; 3], Vec<u8>)>> {
        let Some(local) = &self.0 else {
            return Ok(None);
        };
        let session = local
            .identity
            .home
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .context(BAD)?;
        let file = directory.join(format!("prepare-{}.sh", &local.digest[..16]));
        let mut bytes = vec![];
        verified_script(&file, &local.digest)?.read_to_end(&mut bytes)?;
        Ok(Some((
            [
                session.into(),
                local.identity.signer.clone(),
                local.digest.clone(),
            ],
            bytes,
        )))
    }

    pub(super) fn profile(&self) -> Result<Profile> {
        let Some(local) = &self.0 else {
            return Profile::discover();
        };
        if stat(Path::new(SELECTOR))?.is_some() || stat(Path::new(ACTIVE))?.is_some() {
            let profile = Profile::discover()?;
            ensure!(
                profile.identity == local.identity,
                "Выбран другой профиль Android."
            );
            return Ok(profile);
        }
        check_home(&local.identity.home)?;
        local.script()?;
        Ok(Profile {
            identity: local.identity.clone(),
            active: false,
            panel: Panel::None,
        })
    }

    pub(super) fn activate(&self, profile: Profile) -> Result<Identity> {
        if let Some(local) = &self.0
            && !profile.active
            && stat(Path::new(SELECTOR))?.is_none()
        {
            ensure!(profile.identity == local.identity, BAD);
            let script = local.script()?;
            let answer = super::activation::receipt(
                Command::new("/usr/bin/bash")
                    .args(["--noprofile", "--norc", "-s"])
                    .env_remove("BASH_ENV").env_remove("ENV")
                    .stdin(Stdio::from(script)),
                150,
            ).context("Не удалось подготовить профиль. Проверьте системную авторизацию и закройте обычный сеанс Waydroid.")?;
            ensure!(answer.is_empty(), BAD);
            profile.identity.check()?;
            return Ok(profile.identity);
        }
        profile.activate()
    }
}

impl Temporary {
    fn script(&self) -> Result<fs::File> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().context(BAD)?;
        let path = dir.join(format!("prepare-{}.sh", &self.digest[..16]));
        verified_script(&path, &self.digest)
    }
}

fn verified_script(path: &Path, digest: &str) -> Result<fs::File> {
    use std::io::{Seek, Write};
    let uid = getuid().as_raw();
    let parent = fs::symlink_metadata(path.parent().context(BAD)?)?;
    ensure!(
        parent.is_dir() && parent.uid() == uid && parent.mode() & 0o077 == 0,
        BAD
    );
    let input = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32)
        .open(path)
        .context(BAD)?;
    let meta = input.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.len() <= 65536,
        BAD
    );
    let mut bytes = vec![];
    input.take(65537).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty()
            && bytes.len() <= 65536
            && format!("{:x}", Sha256::digest(&bytes)) == digest,
        BAD
    );
    // Pass only the bytes just checked, never a path that could have changed.
    let mut copy = fs::File::from(rustix::fs::memfd_create(
        "tapshift-profile",
        rustix::fs::MemfdFlags::CLOEXEC,
    )?);
    copy.write_all(&bytes)?;
    copy.rewind()?;
    Ok(copy)
}

fn stat(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context(BAD),
    }
}

fn protected(meta: &Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}

fn directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).context(BAD)?;
    ensure!(meta.is_dir() && protected(&meta), BAD);
    Ok(())
}

fn valid_home(path: &Path) -> bool {
    let Some(name) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    let Some(id) = name.strip_prefix("session.") else {
        return false;
    };
    id.len() == 8
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
        && path.as_os_str() == Path::new(BASE).join(name).join("user").as_os_str()
}

fn selection(path: &Path) -> Result<Option<PathBuf>> {
    let Some(meta) = stat(path)? else {
        return Ok(None);
    };
    ensure!(meta.is_symlink() && meta.uid() == 0, BAD);
    let home = fs::read_link(path).context(BAD)?;
    check_home(&home)?;
    Ok(Some(home))
}

fn check_home(home: &Path) -> Result<()> {
    ensure!(valid_home(home), BAD);
    directory(Path::new(BASE))?;
    directory(home.parent().context(BAD)?)?;
    let owner = fs::symlink_metadata(home).context(BAD)?;
    ensure!(
        owner.is_dir() && owner.uid() == getuid().as_raw() && owner.mode() & 0o7777 == 0o700,
        BAD
    );
    Ok(())
}

fn signer(text: &str, count: usize) -> Result<String> {
    let mut records = text.lines();
    ensure!(text.len() == count * 65 && text.ends_with('\n'), BAD);
    let valid = |line: &str| {
        line.len() == 64 && line.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let id = records.next().filter(|s| valid(s)).context(BAD)?;
    ensure!(records.all(valid), BAD);
    Ok(id.into())
}

fn read_actions(path: &Path, count: usize) -> Result<String> {
    let meta = fs::symlink_metadata(path)
        .context("В профиле нет системных компонентов запуска Google Play и Brawl Stars.")?;
    ensure!(
        protected(&meta) && meta.is_file() && meta.len() == (count * 65) as u64,
        BAD
    );
    signer(&fs::read_to_string(path).context(BAD)?, count)
}

impl Profile {
    pub fn discover() -> Result<Self> {
        ensure!(
            !getuid().is_root(),
            "Запускайте приложение от обычного пользователя."
        );
        let registered = selection(Path::new(SELECTOR))?;
        let running = Path::new(ACTIVE);
        let mut panel = Panel::None;
        let active = if stat(running)?.is_some() {
            directory(running)?;
            let marker = running.join("panel");
            if let Some(meta) = stat(&marker)? {
                ensure!(meta.is_file() && protected(&meta) && meta.len() <= 26, BAD);
                panel = Panel::parse(&fs::read_to_string(marker)?)?;
            }
            selection(&running.join("data"))?
        } else {
            None
        };
        let configured = if registered.is_some() {
            let bin = Path::new(BASE).join("bin");
            directory(&bin)?;
            directory(&bin.join("launchers"))?;
            Some(read_actions(&bin.join("launchers/actions"), 3)?)
        } else {
            None
        };
        if let Some(home) = active {
            let signer = read_actions(&running.join("actions"), 1)?;
            ensure!(
                registered.is_none_or(|p| p == home) && configured.is_none_or(|id| id == signer),
                "Запущен другой профиль Android. Его данные и сеанс оставлены без изменений."
            );
            return Ok(Self {
                identity: Identity { home, signer },
                active: true,
                panel,
            });
        }
        let home = registered.context(UNAVAILABLE)?;
        let socket = stat(Path::new(CONNECTION))?.context("Служба запуска Android выключена.")?;
        ensure!(
            socket.file_type().is_socket()
                && socket.uid() == getuid().as_raw()
                && socket.mode() & 0o777 == 0o600,
            BAD
        );
        Ok(Self {
            identity: Identity {
                home,
                signer: configured.context(BAD)?,
            },
            active: false,
            panel: Panel::None,
        })
    }

    pub fn activate(self) -> Result<Identity> {
        if self.active {
            return Ok(self.identity);
        }
        let mut socket = UnixStream::connect(CONNECTION).context("Служба Android недоступна.")?;
        ensure!(
            rustix::net::sockopt::socket_peercred(&socket)?
                .uid
                .is_root(),
            BAD
        );
        // The registered service closes the socket silently after staging in
        // tmpfs. Older services print the selected path. In both cases the
        // actual proof is the root-owned active selection and bus owner.
        let expected = format!("XDG_DATA_HOME={}\n", self.identity.home.display());
        let start = Instant::now();
        let mut data = vec![0; expected.len() + 1];
        let mut pos = 0;
        while pos < data.len() {
            let left = Duration::from_secs(80)
                .checked_sub(start.elapsed())
                .context("Истекло время запуска Android.")?;
            socket.set_read_timeout(Some(left))?;
            let n = socket
                .read(&mut data[pos..])
                .context("Служба не ответила вовремя.")?;
            if n == 0 {
                break;
            }
            pos += n;
        }
        ensure!(
            pos == 0 || data[..pos] == *expected.as_bytes(),
            "Служба не подтвердила запуск выбранного профиля Android."
        );
        self.identity.check()?;
        Ok(self.identity)
    }
}

impl Identity {
    pub fn home_active(&self) -> Result<bool> {
        Ok(selection(&Path::new(ACTIVE).join("data"))?.as_ref() == Some(&self.home))
    }

    pub fn check(&self) -> Result<()> {
        self.selected().map(drop)
    }

    pub fn selected(&self) -> Result<Profile> {
        let current = Profile::discover()?;
        ensure!(
            current.active && current.identity == *self,
            "Во время запуска сменился профиль Android. Действие отменено."
        );
        Ok(current)
    }

    pub fn entry(&self, destination: Destination) -> String {
        let part = match destination {
            Destination::Play => "play",
            Destination::Game => "game",
        };
        format!("io.tapshift.{part}.c{}", self.signer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn temporary_supervisor_uses_only_the_verified_file() {
        let parent = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let script = parent.path().join("prepare.sh");
        let mut file = fs::File::create(&script).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        let body = b"printf 'ok\\n'\n";
        file.write_all(body).unwrap();
        let digest = format!("{:x}", Sha256::digest(body));
        let verified = verified_script(&script, &digest).unwrap();
        fs::write(&script, "exit 1").unwrap();
        assert!(verified_script(&script, &digest).is_err());
        let cmd = &mut Command::new("/usr/bin/bash");
        cmd.args(["--noprofile", "--norc", "-s"])
            .stdin(Stdio::from(verified));
        assert_eq!(super::super::activation::receipt(cmd, 2).unwrap(), "ok\n");

        fs::write(&script, body).unwrap();
        let link = parent.path().join("link");
        symlink(&script, &link).unwrap();
        assert!(verified_script(&link, &digest).is_err());
        file.set_permissions(fs::Permissions::from_mode(0o644))
            .unwrap();
        assert!(verified_script(&script, &digest).is_err());
    }

    #[test]
    fn panel_uses_only_the_reserved_relay_or_the_original_socket() {
        assert_eq!(Panel::parse("").unwrap(), Panel::Direct);
        let name = "tapshift-input-00acb1312a";
        assert_eq!(
            Panel::parse(&format!("{name}\n")).unwrap(),
            Panel::Relay(name.into())
        );
        for invalid in [
            name,
            "wayland-0\n",
            "tapshift-input-../wayland\n",
            "tapshift-input-00acb1312a\n\n",
        ] {
            assert!(Panel::parse(invalid).is_err());
        }
    }

    #[test]
    fn exact_profile_paths_only() {
        assert!(valid_home(Path::new(
            "/var/lib/tapshift-a13/session.Az09sEe6/user"
        )));
        for tail in [
            "s.01234567/user",
            "session.0123456/user",
            "session.0123456-/user",
            "session.01234567//user",
            "session.01234567/user/",
            "session.01234567/../session.01234567/user",
            "session.01234567/user/data",
        ] {
            assert!(!valid_home(&Path::new(BASE).join(tail)), "{tail}");
        }
    }

    #[test]
    fn entry_bound_to_full_signer() {
        let hash = "2f".repeat(32);
        let single = format!("{hash}\n");
        assert_eq!(signer(&single.repeat(3), 3).unwrap(), hash);
        for bad in [
            single.repeat(2),
            single.trim().to_owned(),
            single.to_uppercase(),
            format!("{single}\n"),
            format!("/{}\n", &hash[1..]),
        ] {
            assert!(signer(&bad, 1).is_err());
        }
        let identity = Identity {
            home: PathBuf::new(),
            signer: signer(&single, 1).unwrap(),
        };
        assert_eq!(
            identity.entry(Destination::Play),
            format!("io.tapshift.play.c{hash}")
        );
        assert_eq!(
            identity.entry(Destination::Game),
            format!("io.tapshift.game.c{hash}")
        );
    }
}
