//! Waydroid's user manager rewrites a launcher on package changes. This is
//! only a wake-up signal. Never read or execute a launcher, or trust it as
//! evidence of an install. Android still has to verify the package.
use super::waydroid_profile;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use std::{
    env,
    mem::MaybeUninit,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TrySendError},
    },
    thread,
};

pub(crate) struct PackageWatch {
    // Drop the receiver before removing the watch so our own IN_IGNORED
    // cannot cause a refresh on disconnect.
    changes: Receiver<()>,
    worker: thread::JoinHandle<()>,
    _registration: Registration,
}

struct Registration {
    fd: Arc<OwnedFd>,
    watch: i32,
}

impl PackageWatch {
    pub(crate) fn start(package: &str, wake: impl Fn() + Send + 'static) -> Option<Self> {
        let data = match waydroid_profile::active_data_home().ok()? {
            Some(profile) => profile,
            None => match env::var_os("XDG_DATA_HOME") {
                Some(dir) => PathBuf::from(dir),
                None => env::home_dir()?.join(".local/share"),
            },
        };
        if !data.is_absolute() {
            return None;
        }
        Self::listen(&data.join("applications"), package, wake)
    }

    fn listen(dir: &Path, package: &str, wake: impl Fn() + Send + 'static) -> Option<Self> {
        let name = format!("waydroid.{package}.desktop");
        let fd = Arc::new(inotify::init(CreateFlags::CLOEXEC).ok()?);
        let watch = inotify::add_watch(
            &*fd,
            dir,
            WatchFlags::ONLYDIR
                | WatchFlags::DONT_FOLLOW
                | WatchFlags::CLOSE_WRITE
                | WatchFlags::MOVE
                | WatchFlags::DELETE
                | WatchFlags::MOVE_SELF,
        )
        .ok()?;
        let (send, changes) = mpsc::sync_channel(1);
        let reader = fd.clone();
        let worker = thread::Builder::new()
            .name("tapshift-waydroid-events".into())
            .spawn(move || {
                let mut buf = [MaybeUninit::uninit(); 4096];
                let mut events = inotify::Reader::new(&*reader, &mut buf);
                loop {
                    let event = match events.next() {
                        Ok(event) => event,
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(_) => break,
                    };
                    let flags = event.events();
                    // A replaced applications directory requires a new
                    // subscription. Trigger a last inspection to re-arm it.
                    let reset = flags.intersects(
                        ReadFlags::IGNORED | ReadFlags::MOVE_SELF | ReadFlags::QUEUE_OVERFLOW,
                    );
                    if reset
                        || event
                            .file_name()
                            .is_some_and(|s| s.to_bytes() == name.as_bytes())
                    {
                        match send.try_send(()) {
                            Ok(()) => wake(),
                            Err(TrySendError::Full(())) => (),
                            Err(TrySendError::Disconnected(())) => break,
                        }
                        if reset {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            changes,
            worker,
            _registration: Registration { fd, watch },
        })
    }

    pub(crate) fn stopped(&self) -> bool {
        self.worker.is_finished()
    }

    pub(crate) fn changed(&self) -> bool {
        self.changes.try_recv().is_ok()
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // IN_IGNORED wakes the blocking read even on an idle desktop.
        let _ = inotify::remove_watch(&*self.fd, self.watch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::BRAWL_STARS;
    use std::{fs, os::unix::fs::symlink, time::Duration};

    #[test]
    fn exact_package_only_and_no_launcher_execution() {
        let dir = tempfile::tempdir().unwrap();
        let (send, wake) = mpsc::channel();
        let watch = PackageWatch::listen(dir.path(), BRAWL_STARS.package, move || {
            let _ = send.send(());
        })
        .unwrap();
        let game = dir
            .path()
            .join(format!("waydroid.{}.desktop", BRAWL_STARS.package));
        let tmp = game.with_extension("desktop.tmp");
        fs::write(&tmp, "invalid launcher").unwrap();
        fs::write(game.with_extension("beta.desktop"), "").unwrap();
        assert!(matches!(
            wake.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        let check = || {
            wake.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(watch.changed());
            assert!(!watch.changed());
        };
        fs::rename(&tmp, &game).unwrap();
        check();
        fs::write(&game, "updated").unwrap();
        check();
        fs::remove_file(game).unwrap();
        check();
        drop(watch);
        assert!(matches!(
            wake.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn replacing_the_directory_invalidates_the_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        fs::create_dir(&apps).unwrap();
        let (send, wake) = mpsc::channel();
        let watch = PackageWatch::listen(&apps, BRAWL_STARS.package, move || {
            let _ = send.send(());
        })
        .unwrap();
        fs::rename(&apps, dir.path().join("previous")).unwrap();
        wake.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(watch.changed());
        watch.worker.join().unwrap();
    }

    #[test]
    fn missing_or_redirected_applications_directory_is_optional() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        assert!(PackageWatch::listen(&apps, BRAWL_STARS.package, || {}).is_none());
        symlink(dir.path(), &apps).unwrap();
        assert!(PackageWatch::listen(&apps, BRAWL_STARS.package, || {}).is_none());
    }
}
