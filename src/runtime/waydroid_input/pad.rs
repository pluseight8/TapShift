use crate::controls::waydroid::Pad;
use eframe::egui::vec2;
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs, GilrsBuilder};

/// Construct only for the focused game. No global keyboard or mouse devices.
pub(super) struct Gamepads {
    source: Option<Gilrs>,
    selected: Option<GamepadId>,
    ready: bool,
    last: Pad,
}

impl Gamepads {
    pub fn new() -> Self {
        Self {
            source: GilrsBuilder::new()
                .with_force_feedback(false)
                .with_default_filters(false)
                .build()
                .ok(),
            selected: None,
            ready: false,
            last: Pad::default(),
        }
    }

    pub fn connected(&self) -> bool {
        self.selected.is_some()
    }

    pub fn last(&self) -> Pad {
        self.last
    }

    // Keep a single gilrs hotplug listener for this connection. After a
    // focus change, discard buffered events until the device is neutral.
    pub fn reset(&mut self) {
        self.ready = false;
        self.last = Pad::default();
    }

    pub fn read(&mut self, dead_zone: f32, samples: &mut Vec<Pad>) {
        let Some(pads) = &mut self.source else { return };
        // Preserve fast button press/release pairs. A noisy stick must not
        // monopolize the Wayland connection.
        let mut drained = false;
        for _ in 0..128 {
            let Some(event) = pads.next_event() else {
                drained = true;
                break;
            };
            if Some(event.id) == self.selected {
                if matches!(event.event, EventType::Disconnected) {
                    self.selected = None;
                    self.ready = false;
                    self.last = Pad::default();
                    samples.push(self.last);
                } else if self.ready {
                    let sample = snapshot(pads.gamepad(event.id));
                    if sample != self.last {
                        self.last = sample;
                        samples.push(sample);
                    }
                }
            }
        }
        pads.inc();
        let Some((id, pad)) = pads.gamepads().next() else {
            if self.selected.take().is_some() {
                self.ready = false;
                self.last = Pad::default();
                samples.push(self.last);
            }
            return;
        };
        if self.selected != Some(id) {
            self.selected = Some(id);
            self.ready = false;
            self.last = Pad::default();
            samples.push(self.last);
        }
        // Never inherit a button or stick held before focus or reconnect.
        if !self.ready && drained {
            self.ready = snapshot(pad).neutral(dead_zone);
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
        primary: pressed(Button::RightTrigger2) || pad.value(Axis::RightZ) > 0.0,
        secondary: pressed(Button::LeftTrigger2) || pad.value(Axis::LeftZ) > 0.0,
        first: pressed(Button::South),
        second: pressed(Button::East),
        start: pressed(Button::Start),
    }
}
