use crate::controls::{gamepad_access::GamepadAccess, gamepads, reconcile_gamepads, waydroid::Pad};
use eframe::egui::vec2;
use gilrs::{Axis, Button, EventType, Gilrs};
use rustix::{
    event::{EventfdFlags, eventfd},
    io::{self, Errno},
};
use std::{
    collections::HashSet,
    os::fd::OwnedFd,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Sample {
    State(Pad),
    Start { switch: bool },
}

#[derive(Default)]
struct Selection {
    ready: HashSet<usize>,
    owner: Option<usize>,
    last: Pad,
}

impl Selection {
    fn disconnect(&mut self, id: usize, samples: &mut Vec<Sample>) {
        self.ready.remove(&id);
        if self.owner == Some(id) {
            self.owner = None;
            self.last = Pad::default();
            samples.push(Sample::State(self.last));
        }
    }

    fn input(
        &mut self,
        id: usize,
        state: Pad,
        start: bool,
        dead_zone: f32,
        samples: &mut Vec<Sample>,
    ) {
        if !self.ready.contains(&id) {
            return;
        }
        if start {
            let switch = self.owner.is_some_and(|old| old != id);
            self.owner = Some(id);
            self.last = state;
            samples.push(Sample::Start { switch });
            return;
        }
        // An idle controller, including a virtual Steam controller, must
        // never win just because it happened to be enumerated first.
        if self.owner.is_none() && !state.neutral(dead_zone) {
            self.owner = Some(id);
        }
        if self.owner == Some(id) && state != self.last {
            self.last = state;
            samples.push(Sample::State(state));
        }
    }
}

// Wait for controller input outside the rendering connection. The Wayland
// loop polls only the notification fd, never a periodic controller timer.
#[derive(Default)]
struct Inbox {
    epoch: u64,
    zone: Option<f32>,
    closed: bool,
    queue: Vec<Sample>,
}

impl Inbox {
    // Return false when the worker must discard its old device state.
    fn enqueue(&mut self, epoch: u64, samples: &mut Vec<Sample>) -> bool {
        if self.epoch != epoch || self.closed || self.zone.is_none() {
            return false;
        }
        if self.queue.len() + samples.len() > 256 {
            // A stalled display must not replay old presses on recovery.
            self.queue.clear();
            self.queue.push(Sample::State(Pad::default()));
            return false;
        }
        self.queue.append(samples);
        true
    }
}

struct Channel {
    inbox: Mutex<Inbox>,
    resume: Condvar,
    wake: OwnedFd,
}

pub(super) struct Gamepads {
    channel: Option<Arc<Channel>>,
    zone: Option<f32>,
    last: Pad,
}

impl Gamepads {
    pub fn new() -> Self {
        Self {
            channel: Channel::start(),
            zone: None,
            last: Pad::default(),
        }
    }

    pub fn last(&self) -> Pad {
        self.last
    }

    pub fn wake(&self) -> Option<&OwnedFd> {
        self.channel.as_ref().map(|connection| &connection.wake)
    }

    pub fn reset(&mut self) {
        if self.zone.take().is_none() {
            return;
        }
        self.last = Pad::default();
        if let Some(channel) = &self.channel {
            let mut inbox = channel.inbox.lock().unwrap();
            inbox.epoch = inbox.epoch.wrapping_add(1);
            inbox.zone = None;
            inbox.queue.clear();
        }
    }

    pub fn read(&mut self, dead_zone: f32, ready: bool, samples: &mut Vec<Sample>) {
        let Some(channel) = &self.channel else { return };
        if self.zone != Some(dead_zone) {
            self.zone = Some(dead_zone);
            channel.inbox.lock().unwrap().zone = self.zone;
            channel.resume.notify_one();
        }
        if !ready || io::read(&channel.wake, &mut [0u8; 8]).is_err() {
            return;
        }
        let mut inbox = channel.inbox.lock().unwrap();
        std::mem::swap(&mut inbox.queue, samples);
        if let Some(Sample::State(state)) = samples.last() {
            self.last = *state;
        }
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        if let Some(channel) = &self.channel {
            channel.inbox.lock().unwrap().closed = true;
            channel.resume.notify_one();
        }
    }
}

impl Channel {
    fn start() -> Option<Arc<Self>> {
        let channel = Arc::new(Self {
            inbox: Mutex::default(),
            resume: Condvar::new(),
            wake: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok()?,
        });
        let worker = Arc::clone(&channel);
        thread::Builder::new()
            .name("tapshift-pad".into())
            .spawn(move || worker.run())
            .ok()?;
        Some(channel)
    }

    fn run(&self) {
        let mut access = GamepadAccess::new();
        let Ok(mut pads) = gamepads() else { return };
        let mut selection = Selection::default();
        let mut samples = Vec::new();
        let mut previous = None;
        loop {
            let (epoch, zone) = {
                let inbox = self.inbox.lock().unwrap();
                let inbox = self
                    .resume
                    .wait_while(inbox, |i| !i.closed && i.zone.is_none())
                    .unwrap();
                if inbox.closed {
                    return;
                }
                (inbox.epoch, inbox.zone.unwrap())
            };
            let wait = previous == Some(epoch);
            if !wait {
                selection = Selection::default();
            }
            previous = Some(epoch);
            samples.clear();
            selection.read(&mut pads, &mut access, zone, wait, &mut samples);
            if samples.is_empty() {
                continue;
            }
            let mut inbox = self.inbox.lock().unwrap();
            // Ignore anything buffered during loss of focus, even if a new
            // window already gained focus before this reader woke up.
            let wake = inbox.queue.is_empty();
            if !inbox.enqueue(epoch, &mut samples) {
                previous = None;
            }
            if wake && !inbox.queue.is_empty() {
                while let Err(e) = io::write(&self.wake, &1u64.to_ne_bytes()) {
                    if e != Errno::INTR {
                        return;
                    }
                }
            }
        }
    }
}

impl Selection {
    fn read(
        &mut self,
        pads: &mut Gilrs,
        access: &mut GamepadAccess,
        dead_zone: f32,
        wait: bool,
        samples: &mut Vec<Sample>,
    ) {
        // Preserve fast button press/release pairs. A noisy stick must not
        // monopolize the Wayland connection.
        let mut drained = false;
        let mut changed = false;
        for i in 0..128 {
            let event = if i == 0 && wait {
                pads.next_event_blocking(Some(Duration::from_millis(100)))
            } else {
                pads.next_event()
            };
            let Some(event) = event else {
                drained = true;
                break;
            };
            let id = usize::from(event.id);
            changed |= matches!(event.event, EventType::Connected | EventType::Disconnected);
            if matches!(event.event, EventType::Disconnected) {
                self.disconnect(id, samples);
            } else {
                let start = matches!(event.event, EventType::ButtonPressed(Button::Start, _));
                self.input(
                    id,
                    snapshot(pads.gamepad(event.id)),
                    start,
                    dead_zone,
                    samples,
                );
            }
        }
        pads.inc();
        if (access.changed() || changed) && reconcile_gamepads(pads) {
            // The replacement can assign different IDs, including for two
            // identical controllers. Do not carry holds between devices.
            *self = Selection::default();
            samples.push(Sample::State(Pad::default()));
            drained = false;
        }

        for (id, pad) in pads.gamepads() {
            let id = usize::from(id);
            if drained && !self.ready.contains(&id) && snapshot(pad).neutral(dead_zone) {
                self.ready.insert(id);
            }
        }
    }
}

fn snapshot(pad: gilrs::Gamepad<'_>) -> Pad {
    let pressed = |b| pad.is_pressed(b) || pad.button_data(b).is_some_and(|s| s.value() > 0.5);
    Pad {
        movement: vec2(pad.value(Axis::LeftStickX), -pad.value(Axis::LeftStickY)),
        direction: vec2(pad.value(Axis::RightStickX), -pad.value(Axis::RightStickY)),
        // In the generic Linux mapping ABS_Z and ABS_RZ are signed axes.
        // Database-mapped pads expose the same controls as button values.
        rt: pressed(Button::RightTrigger2) || pad.value(Axis::RightZ) > 0.0,
        lt: pressed(Button::LeftTrigger2) || pad.value(Axis::LeftZ) > 0.0,
        south: pressed(Button::South),
        east: pressed(Button::East),
        west: pressed(Button::West),
        north: pressed(Button::North),
        rb: pressed(Button::RightTrigger),
        start: pressed(Button::Start),
        menu: pressed(Button::LeftTrigger),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Sample::{Start, State};

    #[test]
    fn stale_focus_and_overload_never_replay_input() {
        let mut inbox = Inbox::default();
        let mut pending = vec![Start { switch: false }];
        assert!(!inbox.enqueue(0, &mut pending));
        inbox.epoch = 1;
        inbox.zone = Some(0.15);
        assert!(!inbox.enqueue(0, &mut pending));
        assert!(inbox.queue.is_empty());
        assert!(inbox.enqueue(1, &mut pending));
        assert!(pending.is_empty());
        assert_eq!(inbox.queue, [Start { switch: false }]);
        let mut burst = vec![Start { switch: true }; 256];
        assert!(!inbox.enqueue(1, &mut burst));
        assert_eq!(inbox.queue, [State(Pad::default())]);
        inbox.closed = true;
        assert!(!inbox.enqueue(1, &mut vec![Start { switch: false }]));
        assert_eq!(inbox.queue, [State(Pad::default())]);
    }

    #[test]
    fn only_a_neutral_device_can_take_over_and_disconnect_releases_once() {
        let mut selection = Selection::default();
        let mut samples = Vec::new();
        let start = Pad {
            start: true,
            ..Pad::default()
        };
        let stick = Pad {
            movement: vec2(0.9, 0.0),
            ..Pad::default()
        };
        let first = Pad {
            south: true,
            ..Pad::default()
        };
        selection.input(1, start, true, 0.15, &mut samples);
        assert!(samples.is_empty());
        selection.ready.extend([0, 1]);
        selection.input(1, start, true, 0.15, &mut samples);
        selection.input(1, start, false, 0.15, &mut samples);
        selection.input(1, Pad::default(), false, 0.15, &mut samples);
        selection.input(1, stick, false, 0.15, &mut samples);
        selection.input(0, first, false, 0.15, &mut samples);
        assert_eq!(
            samples,
            [Start { switch: false }, State(Pad::default()), State(stick)]
        );
        samples.clear();
        selection.input(0, start, true, 0.15, &mut samples);
        selection.input(1, first, false, 0.15, &mut samples);
        selection.disconnect(1, &mut samples);
        selection.input(0, first, false, 0.15, &mut samples);
        selection.disconnect(0, &mut samples);
        selection.disconnect(0, &mut samples);
        selection.input(0, first, false, 0.15, &mut samples);
        assert_eq!(
            samples,
            [Start { switch: true }, State(first), State(Pad::default())]
        );
        assert!(selection.owner.is_none());
        assert!(selection.ready.is_empty());
    }
}
