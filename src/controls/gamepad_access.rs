//! Linux can grant access to a newly attached controller *after* the udev
//! add notification. Gilrs does not retry that failed open on an ACL change.
//! Observe node metadata only. Gilrs remains responsible for identification,
//! opening accessible controllers and reading their events.
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use std::{
    mem::MaybeUninit,
    os::fd::OwnedFd,
    path::Path,
    time::{Duration, Instant},
};

pub(crate) struct GamepadAccess {
    fd: Option<OwnedFd>,
    checked: Instant,
}

impl GamepadAccess {
    pub fn new() -> Self {
        Self {
            fd: listen(Path::new("/dev/input")),
            checked: Instant::now(),
        }
    }

    pub fn changed(&mut self) -> bool {
        if self.checked.elapsed() < Duration::from_millis(100) {
            return false;
        }
        self.checked = Instant::now();
        self.fd.as_ref().is_some_and(pending)
    }
}

fn listen(dir: &Path) -> Option<OwnedFd> {
    let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?;
    inotify::add_watch(
        &fd,
        dir,
        WatchFlags::ONLYDIR | WatchFlags::DONT_FOLLOW | WatchFlags::ATTRIB,
    )
    .ok()?;
    Some(fd)
}

fn pending(fd: &OwnedFd) -> bool {
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buffer);
    let mut changed = false;
    while let Ok(event) = reader.next() {
        changed |= event.events().contains(ReadFlags::QUEUE_OVERFLOW)
            || event
                .file_name()
                .and_then(|f| f.to_bytes().strip_prefix(b"event"))
                .is_some_and(|s| !s.is_empty() && s.iter().all(u8::is_ascii_digit));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn only_permission_changes_on_input_nodes_trigger_a_retry() {
        let dir = tempfile::tempdir().unwrap();
        let fd = listen(dir.path()).unwrap();
        let controller = dir.path().join("event31");
        let other = dir.path().join("event31-other");
        fs::write(&controller, "idle").unwrap();
        fs::write(&other, "idle").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!pending(&fd));
        fs::set_permissions(&controller, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(pending(&fd));
        assert!(!pending(&fd));
    }
}
