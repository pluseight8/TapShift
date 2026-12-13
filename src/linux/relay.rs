//! One event loop per Waydroid session. Each HWC client keeps its own
//! compositor connection, including the original buffer/file descriptors.
mod cursor;
pub(super) mod foreground;
mod gamepads;
mod protocol;
mod seat;

use super::activation::display;
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    event::{PollFd, PollFlags, poll},
    net::sockopt::socket_peercred,
    process::{PidfdFlags, getppid, getuid, pidfd_open},
};
use smallvec::SmallVec;
use std::{
    cell::RefCell,
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    process::{Child, Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};
use wl_proxy::{
    baseline::Baseline,
    client::ClientHandler,
    state::{Destructor, State},
};

// Three service handles, at most 16 HWC clients, two hotplug watches
// and 16 controllers. Keep the display loop off the allocator.
type Watches<'a> = SmallVec<[PollFd<'a>; 64]>;

pub(super) fn temporary_directory(runtime: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("tapshift-input-")
        .rand_bytes(10)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(runtime)
}

fn service_directory(runtime: &Path) -> Result<Option<std::path::PathBuf>> {
    let Some(path) = env::var_os("RUNTIME_DIRECTORY").map(std::path::PathBuf::from) else {
        return Ok(None);
    };
    let valid = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(foreground::valid_name);
    if !valid || path.parent() != Some(runtime) {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_dir() && meta.uid() == getuid().as_raw() && meta.mode() & 0o7777 == 0o700,
        "Неверные права каталога ввода."
    );
    Ok(Some(path))
}

pub(super) fn start(runtime: &Path) -> Result<(String, Child)> {
    let (parent, worker) = UnixStream::pair()?;
    parent.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut child = Command::new(env::current_exe()?)
        .arg("--waydroid-input-worker")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(worker))
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DEBUG")
        .spawn()?;
    let ready = (|| -> Result<String> {
        let mut bytes = Vec::new();
        let mut input = parent.take(64);
        loop {
            let mut ch = [0];
            input.read_exact(&mut ch)?;
            if ch[0] == b'\n' {
                break;
            }
            bytes.push(ch[0]);
        }
        let name = String::from_utf8(bytes)?;
        ensure!(
            foreground::valid_name(&name),
            "Неверное имя сокета Wayland."
        );
        let local = format!("{name}/w");
        let meta = fs::symlink_metadata(runtime.join(&local))?;
        ensure!(
            meta.file_type().is_socket() && meta.uid() == getuid().as_raw(),
            "Нет соединения с Wayland."
        );
        Ok(local)
    })();
    if ready.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok((
        ready.context("Не удалось подключить управление к Wayland.")?,
        child,
    ))
}

struct Disconnect {
    _destroy: Destructor,
}
impl ClientHandler for Disconnect {}

struct Link {
    state: Rc<State>,
    seat: Rc<RefCell<seat::Seat>>,
}

impl Link {
    fn connect(stream: UnixStream, screen: &str) -> Result<Self> {
        let peer = socket_peercred(&stream)?;
        ensure!(
            peer.uid.is_root() || peer.uid == getuid(),
            "Подключение другого пользователя отклонено."
        );
        let state = State::builder(Baseline::V6)
            .with_server_display_name(screen)
            .with_logging(false)
            .build()
            .map_err(|_| anyhow::anyhow!("Wayland не принял соединение."))?;
        let link = Self {
            state,
            seat: Rc::default(),
        };
        let client = link
            .state
            .add_client(&Rc::new(stream.into()))
            .map_err(|_| anyhow::anyhow!("Не удалось подключить Android."))?;
        client.set_handler(Disconnect {
            _destroy: link.state.create_destructor(),
        });
        protocol::install(client.display(), &link.seat);
        Ok(link)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.state.destroy();
    }
}

struct Focus {
    seat: Rc<RefCell<seat::Seat>>,
    generation: u64,
    pads: gamepads::Hub,
}

impl Focus {
    fn for_links(links: &[Link], last: Option<Self>) -> Option<Self> {
        let mut candidates = links
            .iter()
            .filter(|l| l.seat.borrow().settings().is_some());
        let link = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        let state = link.seat.borrow();
        if let Some(old) = last
            && Rc::ptr_eq(&old.seat, &link.seat)
            && state.generation == old.generation
        {
            return Some(old);
        }
        Some(Self {
            seat: link.seat.clone(),
            generation: state.generation,
            pads: gamepads::Hub::new(state.settings()?),
        })
    }

    fn dispatch(&mut self, ready: Option<gamepads::Ready>) {
        let mut seat = self.seat.borrow_mut();
        if self.generation != seat.generation {
            return;
        }
        if let Some(ready) = ready
            && let Some(settings) = seat.settings().cloned()
        {
            self.pads.drain(ready, &settings, |event| seat.pad(event));
        }
        seat.after_dispatch(Instant::now());
    }
}

pub(super) fn run() -> Result<()> {
    let parent = getppid().context("Нет родительского сеанса.")?;
    let watch = pidfd_open(parent, PidfdFlags::empty())?;
    ensure!(
        Some(parent) == getppid() && parent.as_raw_nonzero().get() > 1,
        "Сеанс уже завершился."
    );
    let (runtime, screen) = display()?;
    // Direct launches from pre-existing user services have no dedicated
    // RuntimeDirectory, so keep an owned directory until the parent exits.
    let legacy;
    let directory = if let Some(selected) = service_directory(&runtime)? {
        selected
    } else {
        legacy = temporary_directory(&runtime)?;
        legacy.path().to_owned()
    };
    let socket = directory.join("w");
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let queries = UnixListener::bind(directory.join("focus"))?;
    queries.set_nonblocking(true)?;
    fs::set_permissions(directory.join("focus"), fs::Permissions::from_mode(0o600))?;
    let mut links: Vec<Link> = Vec::new();
    let mut focus = None;
    writeln!(
        io::stdout().lock(),
        "{}",
        directory
            .file_name()
            .context("Нет имени сокета.")?
            .to_string_lossy()
    )?;
    loop {
        links.retain(|link| link.state.is_not_destroyed() && link.state.before_poll().is_ok());
        focus = Focus::for_links(&links, focus);
        let mut fds = Watches::new();
        fds.push(PollFd::new(&watch, PollFlags::IN));
        fds.push(PollFd::new(&listener, PollFlags::IN));
        fds.push(PollFd::new(&queries, PollFlags::IN));
        for link in &links {
            fds.push(PollFd::new(&**link.state.poll_fd(), PollFlags::IN));
        }
        let timeout = if let Some(active) = &focus {
            active.pads.listen(&mut fds);
            active
                .seat
                .borrow()
                .deadline()
                .map(|deadline| {
                    rustix::event::Timespec::try_from(
                        deadline.saturating_duration_since(Instant::now()),
                    )
                })
                .transpose()?
        } else {
            None
        };
        match poll(&mut fds, timeout.as_ref()) {
            Err(rustix::io::Errno::INTR) => continue,
            result => result?,
        };
        if !fds[0].revents().is_empty() {
            return Ok(());
        }
        let accepting = fds[1].revents().contains(PollFlags::IN);
        if !accepting && !fds[1].revents().is_empty() {
            bail!("Соединение с Android закрыто.")
        }
        for (link, fd) in links.iter().zip(&fds[3..]) {
            if !fd.revents().is_empty() && link.state.dispatch_available().is_err() {
                eprintln!("TapShift — Wayland закрыл подключение Android.");
            }
        }
        if fds[2].revents().contains(PollFlags::IN) {
            foreground::answer(&queries, &links, parent.as_raw_nonzero().get() as u32);
        }
        let ready = focus
            .as_ref()
            .and_then(|active| active.pads.ready(&fds[links.len() + 3..]));
        drop(fds);
        if let Some(active) = &mut focus {
            active.dispatch(ready);
        }
        if accepting {
            match listener.accept() {
                Ok((stream, _)) if links.len() < 16 => match Link::connect(stream, &screen) {
                    Ok(link) => links.push(link),
                    Err(error) => eprintln!("TapShift — {error}"),
                },
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
}
