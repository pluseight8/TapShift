//! Native-endian Wayland framing over a private Unix stream. Preserve the
//! independent, ordered SCM_RIGHTS stream (including dmabufs and sync fences).
use super::protocol::Policy;
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
};
use std::{
    collections::VecDeque,
    io::{self, IoSlice, IoSliceMut},
    mem::{self, MaybeUninit},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
};

const MAX_FDS: usize = 64;
const CONTROL: usize = rustix::cmsg_space!(ScmRights(MAX_FDS));
const BLOCK: usize = 16384;
const LIMIT: usize = 512 * 1024;

#[derive(Default)]
struct Stream {
    incomplete: Vec<u8>,
    rights: Vec<OwnedFd>,
}

impl Stream {
    fn receive(&mut self, socket: &UnixStream) -> io::Result<bool> {
        let start = self.incomplete.len();
        self.incomplete.resize(start + BLOCK, 0);
        let mut storage = [MaybeUninit::uninit(); CONTROL];
        let mut control = RecvAncillaryBuffer::new(&mut storage);
        let result = recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut self.incomplete[start..])],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        );
        let received = match result {
            Err(Errno::AGAIN | Errno::INTR) => {
                self.incomplete.truncate(start);
                return Ok(true);
            }
            other => other?,
        };
        if received
            .flags
            .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
        {
            return Err(io::Error::other("truncated Wayland data"));
        }
        self.incomplete.truncate(start + received.bytes);
        for ancillary in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = ancillary {
                self.rights.extend(fds);
            }
        }
        if self.rights.len() > MAX_FDS {
            return Err(io::Error::other("too many pending Wayland descriptors"));
        }
        Ok(received.bytes != 0)
    }

    fn forward(
        &mut self,
        requests: bool,
        policy: &mut Policy,
        to_desktop: &mut Queue,
        to_android: &mut Queue,
    ) -> io::Result<()> {
        let mut offset = 0;
        while self.incomplete.len() - offset >= 8 {
            let input = &self.incomplete[offset..];
            let size = (u32::from_ne_bytes(input[4..8].try_into().unwrap()) >> 16) as usize;
            if size < 8 || !size.is_multiple_of(4) {
                return Err(io::Error::other("invalid Wayland message"));
            }
            if input.len() < size {
                break;
            }
            let frame = &input[..size];
            if requests {
                if policy.request(frame, &mut to_android.current, &mut to_desktop.current)? {
                    to_desktop.current.extend_from_slice(frame);
                }
            } else if policy.event(frame, &mut to_android.current) {
                to_android.current.extend_from_slice(frame);
            }
            offset += size;
        }
        self.incomplete.drain(..offset);
        let destination = if requests { to_desktop } else { to_android };
        if !destination.current.is_empty() {
            destination.seal(mem::take(&mut self.rights))?;
        }
        Ok(())
    }
}

struct Batch {
    bytes: Vec<u8>,
    sent: usize,
    rights: Vec<OwnedFd>,
}

#[derive(Default)]
struct Queue {
    current: Vec<u8>,
    pending: VecDeque<Batch>,
    size: usize,
}

impl Queue {
    fn seal(&mut self, rights: Vec<OwnedFd>) -> io::Result<()> {
        if self.current.is_empty() {
            return Ok(());
        }
        self.size += self.current.len();
        if self.size > LIMIT || self.pending.len() >= 256 {
            return Err(io::Error::other("Wayland client stalled"));
        }
        self.pending.push_back(Batch {
            bytes: mem::take(&mut self.current),
            sent: 0,
            rights,
        });
        Ok(())
    }

    fn flags(&self) -> PollFlags {
        if self.pending.is_empty() {
            PollFlags::IN
        } else {
            PollFlags::IN | PollFlags::OUT
        }
    }

    fn flush(&mut self, socket: &UnixStream) -> io::Result<()> {
        while let Some(batch) = self.pending.front_mut() {
            let mut storage = [MaybeUninit::uninit(); CONTROL];
            let mut control = SendAncillaryBuffer::new(&mut storage);
            let fds: Vec<_> = batch.rights.iter().map(AsFd::as_fd).collect();
            if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(io::Error::other("Wayland descriptor overflow"));
            }
            let bytes = IoSlice::new(&batch.bytes[batch.sent..]);
            let sent = match sendmsg(socket, &[bytes], &mut control, SendFlags::NOSIGNAL) {
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                value => value?,
            };
            // Ancillary data goes with the first successfully written byte.
            batch.rights.clear();
            batch.sent += sent;
            self.size -= sent;
            if batch.sent == batch.bytes.len() {
                let sent = self.pending.pop_front().unwrap();
                if self.current.is_empty() && self.current.capacity() < sent.bytes.capacity() {
                    self.current = sent.bytes;
                    self.current.clear();
                }
            }
        }
        Ok(())
    }
}

pub(super) fn relay(android: UnixStream, desktop: UnixStream) -> io::Result<()> {
    android.set_nonblocking(true)?;
    desktop.set_nonblocking(true)?;
    let (mut client, mut host) = (Stream::default(), Stream::default());
    let (mut to_android, mut to_desktop) = (Queue::default(), Queue::default());
    let mut policy = Policy::default();
    loop {
        let signal = policy.pad_signal();
        let mut fds = [
            PollFd::new(&android, to_android.flags()),
            PollFd::new(&desktop, to_desktop.flags()),
            signal.map_or_else(
                || PollFd::new(&android, PollFlags::empty()),
                |fd| PollFd::new(fd, PollFlags::IN),
            ),
        ];
        let count = if signal.is_some() { 3 } else { 2 };
        let timeout = policy.cursor_timeout().and_then(|d| d.try_into().ok());
        match poll(&mut fds[..count], timeout.as_ref()) {
            Err(Errno::INTR) => continue,
            result => {
                result?;
            }
        }
        let [a, b, pad] = fds.map(|fd| fd.revents());
        if a.intersects(PollFlags::HUP | PollFlags::ERR)
            || b.intersects(PollFlags::HUP | PollFlags::ERR)
        {
            return Ok(());
        }
        if a.contains(PollFlags::IN) {
            if !client.receive(&android)? {
                return Ok(());
            }
            client.forward(true, &mut policy, &mut to_desktop, &mut to_android)?;
        }
        if b.contains(PollFlags::IN) {
            if !host.receive(&desktop)? {
                return Ok(());
            }
            host.forward(false, &mut policy, &mut to_desktop, &mut to_android)?;
        }
        policy.update_pads(pad.contains(PollFlags::IN), &mut to_android.current);
        policy.update_cursor(&mut to_android.current, &mut to_desktop.current);
        to_desktop.seal(Vec::new())?;
        to_android.seal(Vec::new())?;
        to_android.flush(&android)?;
        to_desktop.flush(&desktop)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        time::Duration,
    };

    fn frame() -> Vec<u8> {
        [120u32, (12 << 16) | 7, 0x11aabbcc]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect()
    }

    #[test]
    fn split_frame_keeps_its_descriptor_and_forwards_it_once() {
        let (source, reader) = UnixStream::pair().unwrap();
        let (writer, destination) = UnixStream::pair().unwrap();
        let (mut probe, peer) = UnixStream::pair().unwrap();
        let timeout = Some(Duration::from_secs(2));
        for s in [&reader, &destination, &probe] {
            s.set_read_timeout(timeout).unwrap();
        }
        let mut policy = Policy::default();
        let mut input = Stream::default();
        let mut sender = Queue::default();
        let mut android = Queue::default();
        let mut desktop = Queue::default();
        let bytes = frame();
        sender.current.extend_from_slice(&bytes[..6]);
        sender.seal(vec![peer.into()]).unwrap();
        sender.flush(&source).unwrap();
        assert!(input.receive(&reader).unwrap());
        input
            .forward(true, &mut policy, &mut desktop, &mut android)
            .unwrap();
        assert!(desktop.pending.is_empty());
        assert_eq!(input.rights.len(), 1);
        sender.current.extend_from_slice(&bytes[6..]);
        sender.current.extend_from_slice(&bytes);
        sender.seal(Vec::new()).unwrap();
        sender.flush(&source).unwrap();
        assert!(input.receive(&reader).unwrap());
        input
            .forward(true, &mut policy, &mut desktop, &mut android)
            .unwrap();
        assert!(input.rights.is_empty());
        desktop.flush(&writer).unwrap();
        let mut recv = Stream::default();
        assert!(recv.receive(&destination).unwrap());
        assert_eq!(recv.incomplete, bytes.repeat(2));
        assert_eq!(recv.rights.len(), 1);
        let mut transferred = UnixStream::from(recv.rights.pop().unwrap());
        transferred.write_all(b"ok").unwrap();
        let mut data = [0; 2];
        probe.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"ok");
    }

    #[test]
    fn malformed_frames_and_stalled_clients_have_hard_bounds() {
        for size in [0u32, 4, 9, 65535] {
            let mut s = Stream::default();
            s.incomplete.extend_from_slice(&55u32.to_ne_bytes());
            s.incomplete.extend_from_slice(&(size << 16).to_ne_bytes());
            assert!(
                s.forward(
                    false,
                    &mut Policy::default(),
                    &mut Queue::default(),
                    &mut Queue::default()
                )
                .is_err()
            );
        }
        let mut q = Queue::default();
        q.current.resize(LIMIT, 0);
        q.seal(Vec::new()).unwrap();
        q.current.push(0);
        assert!(q.seal(Vec::new()).is_err());
    }
}
