//! Only open joystick event nodes for the current desktop user, and only
//! while the target window is focused. No EVIOCGRAB, chmod, or /dev/uinput.
use crate::controls::{
    Pad, Point,
    settings::{Button, Settings},
};
use evdev::{
    AbsoluteAxisCode as Axis, EventSummary, KeyCode as Key, SynchronizationCode as Sync,
    raw_stream::RawDevice,
};
use rustix::{
    event::{PollFd, PollFlags},
    fs::{self, Access, OFlags, inotify},
};
use smallvec::SmallVec;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    os::{
        fd::OwnedFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const LIMIT: usize = 16;

#[derive(Default, Copy, Clone, Debug)]
struct Range {
    min: i32,
    max: i32,
    value: i32,
}

impl Range {
    fn unit(self) -> Option<f64> {
        (self.max > self.min).then(|| {
            let value = f64::from(self.value.clamp(self.min, self.max));
            (value - f64::from(self.min)) / (f64::from(self.max) - f64::from(self.min))
        })
    }

    fn stick(self) -> f64 {
        let Some(n) = self.unit() else { return 0. };
        // Both 127 and 128 can be neutral on 0..255 sticks. Eliminate
        // just this half-step even for users choosing a 0% dead zone.
        if (2 * i64::from(self.value) - i64::from(self.max) - i64::from(self.min)).abs() <= 1 {
            0.
        } else {
            2. * n - 1.
        }
    }
    fn trigger(self, held: bool) -> bool {
        self.unit()
            .is_some_and(|v| v >= if held { 0.35 } else { 0.55 })
    }
}

#[derive(Default)]
struct Sample {
    axes: [Range; 22], // ABS_X through ABS_HAT2Y
    digital: Pad,
    dpad: [bool; 4],
    triggers: [bool; 4],
}

impl Sample {
    fn read(device: &RawDevice) -> io::Result<Self> {
        let mut sample = Self::default();
        for (code, info) in device.get_absinfo()? {
            if let Some(axis) = sample.axes.get_mut(usize::from(code.0)) {
                *axis = Range {
                    value: info.value(),
                    min: info.minimum(),
                    max: info.maximum(),
                };
            }
        }
        for key in device.get_key_state()?.iter() {
            sample.key(key, true);
        }
        Ok(sample)
    }

    fn key(&mut self, code: Key, pressed: bool) {
        let direction = match code {
            Key::BTN_DPAD_UP => Some(0),
            Key::BTN_DPAD_LEFT => Some(1),
            Key::BTN_DPAD_DOWN => Some(2),
            Key::BTN_DPAD_RIGHT => Some(3),
            _ => None,
        };
        if let Some(i) = direction {
            self.dpad[i] = pressed;
            return;
        }
        let button = match code {
            Key::BTN_START => {
                self.digital.start = pressed;
                return;
            }
            Key::BTN_TL => {
                self.digital.menu = pressed;
                return;
            }
            Key::BTN_TR => Button::Rb,
            Key::BTN_TL2 => Button::Lt,
            Key::BTN_TR2 => Button::Rt,
            Key::BTN_SOUTH => Button::A,
            Key::BTN_EAST => Button::B,
            Key::BTN_NORTH => Button::X,
            Key::BTN_WEST => Button::Y,
            Key::BTN_THUMBL => Button::Ls,
            Key::BTN_THUMBR => Button::Rs,
            _ => return,
        };
        self.digital.buttons[button as usize] = pressed;
    }

    fn snapshot(&mut self) -> Pad {
        let get = |axis: Axis| self.axes[usize::from(axis.0)];
        let mut pad = self.digital;
        let available = |axis| get(axis).max > get(axis).min;
        let point = |x, y| Point(get(x).stick(), get(y).stick());
        // Direct D-pad presses take precedence over a drifting stick.
        // Some controllers also emit HAT0 for those same presses.
        let [up, left, down, right] = self.dpad;
        let hat = point(Axis::ABS_HAT0X, Axis::ABS_HAT0Y);
        pad.left = if up || left || down || right {
            let axis =
                |positive, negative| f64::from(u8::from(positive)) - f64::from(u8::from(negative));
            Point(axis(right, left), axis(down, up))
        } else if hat != Point::default() {
            hat
        } else {
            point(Axis::ABS_X, Axis::ABS_Y)
        };
        // Bluetooth pads can report their second stick on Z/RZ with
        // independent BRAKE/GAS triggers. Never use an axis for both.
        let split = !available(Axis::ABS_RX)
            && !available(Axis::ABS_RY)
            && available(Axis::ABS_Z)
            && available(Axis::ABS_RZ)
            && available(Axis::ABS_BRAKE)
            && available(Axis::ABS_GAS);
        pad.right = if split {
            point(Axis::ABS_Z, Axis::ABS_RZ)
        } else {
            point(Axis::ABS_RX, Axis::ABS_RY)
        };
        let trigger = |primary, secondary, hat| {
            if !split && available(primary) {
                primary
            } else if available(secondary) {
                secondary
            } else {
                hat
            }
        };
        let triggers = [
            trigger(Axis::ABS_Z, Axis::ABS_BRAKE, Axis::ABS_HAT2Y),
            trigger(Axis::ABS_RZ, Axis::ABS_GAS, Axis::ABS_HAT2X),
            Axis::ABS_HAT1Y,
            Axis::ABS_HAT1X,
        ];
        for (down, axis) in self.triggers.iter_mut().zip(triggers) {
            let range = get(axis);
            // Signed hats centered at zero are directional pads.
            *down = (axis.0 < Axis::ABS_HAT1X.0 || range.min >= 0) && range.trigger(*down);
        }
        let [lt, rt, lb, rb] = self.triggers;
        pad.buttons[Button::Rt as usize] |= rt;
        pad.buttons[Button::Lt as usize] |= lt;
        pad.buttons[Button::Rb as usize] |= rb;
        pad.menu |= lb;
        pad
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Event {
    Start(u64),
    Report(u64, Pad),
    Lost(u64),
}

#[derive(Default)]
struct Gate {
    ready: bool,
    last: Pad,
}

impl Gate {
    fn observe(&mut self, id: u64, state: Pad, settings: &Settings, send: &mut impl FnMut(Event)) {
        let prev = std::mem::replace(&mut self.last, state);
        if !self.ready {
            self.ready = !state.start && state.resting(settings);
        } else if state != prev {
            if state.start && !prev.start {
                send(Event::Start(id));
            }
            send(Event::Report(id, state));
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Node {
    dev: u64,
    ino: u64,
    path: PathBuf,
}
impl Node {
    fn candidate(dev: &udev::Device) -> Option<Self> {
        let enabled = |name| dev.property_value(name) == Some(OsStr::new("1"));
        if !enabled("ID_INPUT_JOYSTICK")
            || enabled("ID_INPUT_KEYBOARD")
            || enabled("ID_INPUT_TOUCHSCREEN")
        {
            return None;
        }
        let path = dev.devnode()?;
        let number = path.file_name()?.to_str()?.strip_prefix("event")?;
        if number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
            || path.parent() != Some(Path::new("/dev/input"))
        {
            return None;
        }
        let info = path.symlink_metadata().ok()?;
        if !info.file_type().is_char_device()
            || info.rdev() != dev.devnum()?
            || fs::access(path, Access::READ_OK).is_err()
        {
            return None;
        }
        Some(Self {
            dev: info.rdev(),
            ino: info.ino(),
            path: path.into(),
        })
    }
}

struct Device {
    node: Node,
    device: RawDevice,
    sample: Sample,
    gate: Gate,
    dropped: bool,
}

impl Device {
    fn open(node: Node, settings: &Settings) -> Option<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32)
            .open(&node.path)
            .ok()?;
        let info = file.metadata().ok()?;
        if !info.file_type().is_char_device() || info.rdev() != node.dev || info.ino() != node.ino {
            return None;
        }
        let device = RawDevice::from_fd(file.into()).ok()?;
        let keys = device.supported_keys()?;
        if !keys.contains(Key::BTN_SOUTH)
            || !keys.contains(Key::BTN_START)
            || keys.contains(Key::KEY_A)
        {
            return None;
        }
        let directions = [
            Key::BTN_DPAD_UP,
            Key::BTN_DPAD_DOWN,
            Key::BTN_DPAD_LEFT,
            Key::BTN_DPAD_RIGHT,
        ];
        let has_axes = device.supported_absolute_axes().is_some_and(|axes| {
            [
                (Axis::ABS_X, Axis::ABS_Y),
                (Axis::ABS_HAT0X, Axis::ABS_HAT0Y),
            ]
            .iter()
            .any(|&(x, y)| axes.contains(x) && axes.contains(y))
        });
        if !has_axes && !directions.iter().all(|&key| keys.contains(key)) {
            return None;
        }
        let mut sample = Sample::read(&device).ok()?;
        let last = sample.snapshot();
        let gate = Gate {
            ready: !last.start && last.resting(settings),
            last,
        };
        Some(Self {
            node,
            device,
            sample,
            gate,
            dropped: false,
        })
    }

    fn read(
        &mut self,
        id: u64,
        settings: &Settings,
        send: &mut impl FnMut(Event),
    ) -> io::Result<()> {
        // Limit a flood to a bounded number of kernel batches per dispatch.
        for _ in 0..8 {
            let mut got_event = false;
            let mut resync = false;
            let events = match self.device.fetch_events() {
                Ok(events) => events,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            for raw in events {
                got_event = true;
                match raw.destructure() {
                    EventSummary::Synchronization(_, Sync::SYN_DROPPED, _) => {
                        self.dropped = true;
                        self.gate = Gate::default();
                        send(Event::Lost(id));
                    }
                    EventSummary::Synchronization(_, Sync::SYN_REPORT, _) if self.dropped => {
                        // Read the kernel's current state after this batch.
                        // Discard the partial reports. Never replay a button.
                        resync = true;
                    }
                    _ if self.dropped => (),
                    EventSummary::Synchronization(_, Sync::SYN_REPORT, _) => {
                        self.gate
                            .observe(id, self.sample.snapshot(), settings, send);
                    }
                    EventSummary::AbsoluteAxis(_, axis, v) => {
                        if let Some(a) = self.sample.axes.get_mut(usize::from(axis.0)) {
                            a.value = v;
                        }
                    }
                    EventSummary::Key(_, key, v @ (0 | 1)) => self.sample.key(key, v == 1),
                    _ => (),
                }
            }
            if !got_event {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if resync {
                self.sample = Sample::read(&self.device)?;
                self.dropped = false;
                self.gate
                    .observe(id, self.sample.snapshot(), settings, send);
            }
        }
        Ok(())
    }
}

pub(super) struct Hub {
    monitor: Option<udev::MonitorSocket>,
    permissions: Option<OwnedFd>,
    pads: BTreeMap<u64, Device>,
    next_id: u64,
}

// Resolve readiness to device IDs before a hotplug scan can remove a pad
// and reuse its descriptor or its old index for a different controller.
pub(super) struct Ready {
    monitor: bool,
    permissions: bool,
    devices: SmallVec<[u64; LIMIT]>,
}

impl Ready {
    fn gather(
        mut events: impl Iterator<Item = bool>,
        monitor: bool,
        permissions: bool,
        ids: impl Iterator<Item = u64>,
    ) -> Option<Self> {
        let monitor = monitor && events.next()?;
        let permissions = permissions && events.next()?;
        let devices: SmallVec<_> = ids
            .zip(events)
            .filter_map(|(id, ready)| ready.then_some(id))
            .collect();
        (monitor || permissions || !devices.is_empty()).then_some(Self {
            monitor,
            permissions,
            devices,
        })
    }
}

fn permissions() -> Option<OwnedFd> {
    use inotify::{CreateFlags as C, WatchFlags as W};
    let changes = inotify::init(C::NONBLOCK | C::CLOEXEC).ok()?;
    inotify::add_watch(
        &changes,
        "/dev/input",
        W::ATTRIB | W::CREATE | W::DELETE | W::MOVE,
    )
    .ok()?;
    Some(changes)
}

fn attached() -> io::Result<Vec<Node>> {
    let mut list = udev::Enumerator::new()?;
    list.match_subsystem("input")?;
    list.match_sysname("event*")?;
    list.match_property("ID_INPUT_JOYSTICK", "1")?;
    Ok(list
        .scan_devices()?
        .filter_map(|d| Node::candidate(&d))
        .take(LIMIT)
        .collect())
}

impl Hub {
    pub fn new(settings: &Settings) -> Self {
        let monitor = udev::MonitorBuilder::new()
            .and_then(|b| b.match_subsystem("input"))
            .and_then(|b| b.listen())
            .ok();
        let mut hub = Self {
            monitor,
            permissions: permissions(),
            pads: BTreeMap::new(),
            next_id: 1,
        };
        hub.refresh(settings, &mut |_| {});
        hub
    }
    fn refresh(&mut self, settings: &Settings, send: &mut impl FnMut(Event)) {
        let Ok(current) = attached() else { return };
        self.pads.retain(|id, d| {
            let present = current.contains(&d.node);
            if !present {
                send(Event::Lost(*id));
            }
            present
        });
        for node in current {
            if !self.pads.values().any(|d| d.node == node)
                && let Some(device) = Device::open(node, settings)
            {
                self.pads.insert(self.next_id, device);
                self.next_id += 1;
            }
        }
    }

    pub fn listen<'a>(&'a self, fds: &mut super::Watches<'a>) {
        if let Some(monitor) = &self.monitor {
            fds.push(PollFd::new(monitor, PollFlags::IN));
        }
        if let Some(watch) = &self.permissions {
            fds.push(PollFd::new(watch, PollFlags::IN));
        }
        for pad in self.pads.values() {
            fds.push(PollFd::new(&pad.device, PollFlags::IN));
        }
    }

    pub fn ready(&self, watched: &[PollFd<'_>]) -> Option<Ready> {
        Ready::gather(
            watched.iter().map(|fd| !fd.revents().is_empty()),
            self.monitor.is_some(),
            self.permissions.is_some(),
            self.pads.keys().copied(),
        )
    }

    pub fn drain(&mut self, ready: Ready, settings: &Settings, mut send: impl FnMut(Event)) {
        let mut scan = ready.monitor
            && self
                .monitor
                .as_ref()
                .is_some_and(|m| m.iter().take(128).count() != 0);
        if ready.permissions
            && let Some(watch) = &self.permissions
        {
            let mut bytes = [0u8; 4096];
            for _ in 0..8 {
                match rustix::io::read(watch, &mut bytes[..]) {
                    Ok(n) if n > 0 => scan = true,
                    _ => break,
                }
            }
        }
        if scan {
            self.refresh(settings, &mut send);
        }
        for id in ready.devices {
            if let Some(pad) = self.pads.get_mut(&id)
                && pad.read(id, settings, &mut send).is_err()
            {
                self.pads.remove(&id);
                send(Event::Lost(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_tracks_devices_with_and_without_hotplug_watches() {
        for monitor in [false, true] {
            for permissions in [false, true] {
                let watches = usize::from(monitor) + usize::from(permissions);
                let ids = [8, 29, 42];
                let gather = |events: &[bool]| {
                    Ready::gather(
                        events.iter().copied(),
                        monitor,
                        permissions,
                        ids.into_iter(),
                    )
                };
                let mut events = vec![false; watches + ids.len()];
                assert!(gather(&events).is_none());
                events[watches + 1] = true;
                let selected = gather(&events).unwrap();
                assert_eq!(selected.devices.as_slice(), [29]);
                assert!(!selected.monitor && !selected.permissions);
                events.fill(true);
                let all = gather(&events).unwrap();
                assert_eq!(all.devices.as_slice(), ids);
                assert_eq!(all.monitor, monitor);
                assert_eq!(all.permissions, permissions);
                assert!(!all.devices.spilled());
            }
        }
    }

    #[test]
    fn neutral_gate_and_no_start_repeat() {
        let mut gate = Gate::default();
        let mut events = vec![];
        let s = Settings::default();
        let held = Pad {
            start: true,
            ..Pad::default()
        };
        let displaced = Pad {
            left: Point(0.8, 0.),
            ..Pad::default()
        };
        for sample in [
            held,
            displaced,
            Pad::default(),
            held,
            held,
            Pad::default(),
            displaced,
        ] {
            gate.observe(7, sample, &s, &mut |event| events.push(event));
        }
        assert_eq!(
            events,
            [
                Event::Start(7),
                Event::Report(7, held),
                Event::Report(7, Pad::default()),
                Event::Report(7, displaced)
            ]
        );
    }
    fn set_axis(sample: &mut Sample, axis: Axis, min: i32, max: i32, value: i32) {
        sample.axes[usize::from(axis.0)] = Range { min, max, value };
    }

    #[test]
    fn digital_and_hat_dpad_take_precedence_without_adding_duplicate_input() {
        let mut sample = Sample::default();
        set_axis(&mut sample, Axis::ABS_X, -100, 100, 60);
        set_axis(&mut sample, Axis::ABS_HAT0X, -1, 1, -1);
        assert_eq!(sample.snapshot().left, Point(-1., 0.));
        sample.key(Key::BTN_DPAD_LEFT, true);
        sample.key(Key::BTN_DPAD_UP, true);
        assert_eq!(sample.snapshot().left, Point(-1., -1.));
        sample.key(Key::BTN_DPAD_RIGHT, true);
        assert_eq!(sample.snapshot().left, Point(0., -1.));
        for key in [Key::BTN_DPAD_LEFT, Key::BTN_DPAD_RIGHT, Key::BTN_DPAD_UP] {
            sample.key(key, false);
        }
        set_axis(&mut sample, Axis::ABS_HAT0X, -1, 1, 0);
        assert!((sample.snapshot().left.0 - 0.6).abs() < 1e-6);
    }

    #[test]
    fn independent_bluetooth_stick_never_fires_a_trigger() {
        let mut sample = Sample::default();
        set_axis(&mut sample, Axis::ABS_Z, -1023, 1023, 1023);
        set_axis(&mut sample, Axis::ABS_RZ, -1023, 1023, -1023);
        set_axis(&mut sample, Axis::ABS_GAS, 0, 1023, 0);
        set_axis(&mut sample, Axis::ABS_BRAKE, 0, 1023, 0);
        let pad = sample.snapshot();
        assert_eq!(pad.right, Point(1., -1.));
        assert!(!pad.down(Button::Lt) && !pad.down(Button::Rt));
        set_axis(&mut sample, Axis::ABS_GAS, 0, 1023, 1023);
        assert!(sample.snapshot().down(Button::Rt));
        set_axis(&mut sample, Axis::ABS_BRAKE, 0, 1023, 820);
        assert!(sample.snapshot().down(Button::Lt));
        assert_eq!(sample.snapshot().right, Point(1., -1.));
    }

    #[test]
    fn unipolar_hat_triggers_are_independent_from_directional_hats() {
        let mut sample = Sample::default();
        set_axis(&mut sample, Axis::ABS_HAT2X, 0, 255, 255);
        set_axis(&mut sample, Axis::ABS_HAT2Y, -1, 1, 1);
        set_axis(&mut sample, Axis::ABS_HAT1Y, 0, 255, 200);
        let pad = sample.snapshot();
        assert!(pad.menu && pad.down(Button::Rt));
        assert!(!pad.down(Button::Lt));
        assert_eq!(pad.left, Point::default());
    }

    #[test]
    fn asymmetric_axes_and_trigger_hysteresis() {
        for value in [127, 128] {
            assert_eq!(
                Range {
                    min: 0,
                    max: 255,
                    value
                }
                .stick(),
                0.
            );
        }
        assert_eq!(
            Range {
                min: i32::MIN,
                max: i32::MAX,
                value: i32::MIN
            }
            .stick(),
            -1.
        );
        let mut s = Sample::default();
        for (value, down) in [
            (0, false),
            (100, false),
            (150, true),
            (110, true),
            (60, false),
        ] {
            s.axes[5] = Range {
                min: 0,
                max: 255,
                value,
            };
            assert_eq!(s.snapshot().down(Button::Rt), down);
        }
        s.key(Key::BTN_TR2, true);
        assert!(s.snapshot().down(Button::Rt));
        s.key(Key::BTN_TR2, false);
        assert!(!s.snapshot().down(Button::Rt));
    }
}
