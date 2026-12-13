//! Best-effort confirmation of keyboard focus. A request accepted by
//! IPlatform does not prove that the target window is already on screen.
//! No window titles, package lists, frames, or input data leave the relay.
use super::{Link, seat::App};
use crate::Destination;
use rustix::{
    net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt::socket_peercred},
    process::getuid,
};
use std::{
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(in crate::linux) fn valid_name(name: &str) -> bool {
    name.strip_prefix("tapshift-input-")
        .is_some_and(|id| id.len() == 10 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
}

pub(super) fn answer(queries: &UnixListener, links: &[Link], pid: u32) {
    let Ok((mut peer, _)) = queries.accept() else {
        return;
    };
    if peer.set_nonblocking(true).is_err()
        || !socket_peercred(&peer).is_ok_and(|u| u.uid == getuid())
    {
        return;
    }
    let mut apps = links
        .iter()
        .filter(|l| l.state.is_not_destroyed())
        .filter_map(|l| l.seat.borrow().foreground());
    let app = match (apps.next(), apps.next()) {
        (Some(App::Play), None) => b'P',
        (Some(App::Game), None) => b'G',
        _ => b'-',
    };
    let mut packet = [app; 5];
    packet[..4].copy_from_slice(&pid.to_le_bytes());
    let _ = peer.write_all(&packet);
}

fn query(socket: &Path, pid: u32) -> Option<u8> {
    let addr = SocketAddrUnix::new(socket).ok()?;
    let fd = net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    net::connect(&fd, &addr).ok()?;
    let mut stream = UnixStream::from(fd);
    if socket_peercred(&stream).ok()?.uid != getuid() {
        return None;
    }
    stream.set_nonblocking(false).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(170)))
        .ok()?;
    let mut packet = [0; 5];
    stream.read_exact(&mut packet).ok()?;
    (packet[..4] == pid.to_le_bytes()).then_some(packet[4])
}

fn address(runtime: &Path, screen: Option<&str>) -> Option<std::path::PathBuf> {
    let name = screen?.strip_suffix("/w")?;
    valid_name(name).then(|| runtime.join(name).join("focus"))
}

// Frozen Android keeps the host relay alive. Querying the host socket
// never calls Binder, resumes Android or opens an application.
pub(in crate::linux) fn online(screen: Option<&str>, pid: u32) -> bool {
    let runtime = std::path::PathBuf::from(format!("/run/user/{}", getuid().as_raw()));
    address(&runtime, screen)
        .and_then(|socket| query(&socket, pid))
        .is_some_and(|app| matches!(app, b'P' | b'G' | b'-'))
}

pub(in crate::linux) fn confirm(
    runtime: &Path,
    screen: Option<&str>,
    pid: u32,
    destination: Destination,
) -> bool {
    let Some(socket) = address(runtime, screen) else {
        return false;
    };
    let requested = match destination {
        Destination::Play => b'P',
        Destination::Game => b'G',
    };
    let start = Instant::now();
    loop {
        match query(&socket, pid) {
            Some(app) if app == requested => return true,
            Some(_) if start.elapsed() < Duration::from_secs(8) => {
                thread::sleep(Duration::from_millis(100))
            }
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_pid_of_the_current_session_can_confirm_a_window() {
        let tmp = tempfile::tempdir().unwrap();
        let name = "tapshift-input-Ab12cDEF07/w";
        let path = address(tmp.path(), Some(name)).unwrap();
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let worker = thread::spawn(move || {
            for _ in 0..2 {
                let (mut client, _) = listener.accept().unwrap();
                let mut packet = vec![];
                packet.extend_from_slice(&574u32.to_le_bytes());
                packet.push(b'P');
                client.write_all(&packet).unwrap();
            }
        });
        assert!(!confirm(tmp.path(), Some(name), 315, Destination::Play));
        assert!(confirm(tmp.path(), Some(name), 574, Destination::Play));
        worker.join().unwrap();
        assert!(!confirm(tmp.path(), Some(name), 574, Destination::Game));
        for other in [
            None,
            Some("wayland-0"),
            Some("tapshift-input-0123456789/w/../w"),
        ] {
            assert!(address(tmp.path(), other).is_none());
        }
    }

    #[test]
    fn only_a_private_display_inside_the_runtime_directory() {
        assert!(valid_name("tapshift-input-Ab12cDEF07"));
        for name in [
            "wayland-0",
            "tapshift-input-abcdefghi",
            "tapshift-input-ab/defghij",
            "/tmp/tapshift-input-Ab12cDEF07",
            "tapshift-input-Ab12cDEF07/w",
        ] {
            assert!(!valid_name(name));
        }
    }
}
