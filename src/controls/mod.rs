//! Manual input only. Geometry and current physical input determine all
//! contacts. There is no app data, timing of button presses, or game model.
pub mod settings;

use settings::{Button, F8, MOUSE, Settings};
use std::time::Duration;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Point(pub f64, pub f64);

impl Point {
    fn magnitude(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn scale(self, factor: f64) -> Self {
        Self(self.0 * factor, self.1 * factor)
    }
    fn offset(self, delta: Self) -> Self {
        Self(self.0 + delta.0, self.1 + delta.1)
    }
    fn limited(self) -> Self {
        self.scale(1.0 / self.magnitude().max(1.0))
    }

    fn analog(self, settings: &Settings) -> Self {
        let d = f64::from(settings.dead_zone) / 100.;
        let len = self.magnitude();
        if !len.is_finite() || len <= d {
            return Self::default();
        }
        let gain = f64::from(settings.sensitivity) / 100.;
        let fraction = ((len.min(1.) - d) / (1. - d) * gain).min(1.);
        self.scale(fraction / len)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Option<Self> {
        if !(64..=32768).contains(&width)
            || !(64..=32768).contains(&height)
            || x.unsigned_abs() > 32768
            || y.unsigned_abs() > 32768
        {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }
    fn short(self) -> f64 {
        f64::from(self.width.min(self.height))
    }
    fn clip(self, point: Point) -> Point {
        Point(
            point
                .0
                .clamp(self.x as f64, (self.x + self.width - 1) as f64),
            point
                .1
                .clamp(self.y as f64, (self.y + self.height - 1) as f64),
        )
    }
    fn at(self, x: u8, y: u8) -> Point {
        self.clip(Point(
            self.x as f64 + self.width as f64 * f64::from(x) / 100.,
            self.y as f64 + self.height as f64 * f64::from(y) / 100.,
        ))
    }
    fn center(self) -> Point {
        self.at(50, 50)
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    pub left: Point,
    pub right: Point,
    pub start: bool,
    pub menu: bool,
    pub buttons: [bool; 9],
}

impl Pad {
    pub fn down(&self, key: Button) -> bool {
        self.buttons[key as usize]
    }
    pub fn resting(&self, settings: &Settings) -> bool {
        self.left.analog(settings) == Point::default()
            && self.right.analog(settings) == Point::default()
            && !self.menu
            && !self.buttons.contains(&true)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Touch {
    Down(i32, Point),
    Drag(i32, Point),
    Up(i32),
}

// Android HWC has ten touch slots. The first five represent the movement
// stick, two action sticks, and two buttons. The last two are direct pointers.
const CONTACTS: usize = 7;
const DIRECT: usize = 5;
const MENU: usize = 6;

#[derive(Clone, Copy)]
struct Contact {
    origin: Point,
    point: Point,
}

impl Contact {
    fn here(point: Point) -> Self {
        Self {
            origin: point,
            point,
        }
    }
}

pub struct Mapper {
    pub settings: Settings,
    area: Area,
    enabled: bool,
    held: [bool; 9],
    mouse: Option<Point>,
    pad: Pad,
    cursor: Point,
    cursor_ready: bool,
    click_ready: bool,
    wait_for_neutral: bool,
    sent: [Option<Point>; CONTACTS],
}

impl Mapper {
    pub fn new(settings: Settings, area: Area) -> Self {
        Self {
            settings,
            area,
            enabled: false,
            held: [false; 9],
            mouse: None,
            pad: Pad::default(),
            cursor: area.center(),
            cursor_ready: false,
            click_ready: false,
            wait_for_neutral: false,
            sent: [None; CONTACTS],
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn clear(&mut self) {
        self.enabled = false;
        self.held.fill(false);
        self.pad = Pad::default();
        self.cursor_ready = false;
        self.click_ready = false;
        self.wait_for_neutral = false;
    }

    pub fn resize(&mut self, area: Area) {
        if area == self.area {
            return;
        }
        // Keep the user's choice of input mode on the same surface.
        // Old touches have coordinates in the previous layout. End them
        // once and require fresh actions before touching the new layout.
        let enabled = self.enabled;
        let wait = self.wait_for_neutral || !self.pad.resting(&self.settings);
        self.clear();
        self.enabled = enabled;
        self.wait_for_neutral = enabled && wait;
        self.area = area;
        self.cursor = area.center();
        self.mouse = None;
    }

    pub fn toggle(&mut self) {
        if self.enabled {
            self.clear()
        } else {
            self.enabled = true;
        }
    }

    pub fn start_controller(&mut self) {
        self.clear();
        self.enabled = true;
        // Start can be pressed with a held trigger, or on a second device.
        // Do not turn old inputs into new game contacts.
        self.wait_for_neutral = true;
    }

    pub fn set_mouse(&mut self, point: Option<Point>) {
        self.mouse = point.map(|p| self.area.clip(p));
        if self.mouse.is_none() {
            for (i, key) in self.settings.actions.iter().enumerate() {
                if *key >= MOUSE || matches!(i, 0 | 1 | 4) {
                    self.held[4 + i] = false;
                }
            }
        }
    }

    /// The caller tracks consumed physical downs so their matching ups cannot
    /// leak to a different app or be mistaken for an Android key release.
    pub fn press(&mut self, code: u16, down: bool) -> bool {
        if code == F8 {
            if down {
                self.toggle();
            }
            return true;
        }
        if !self.enabled {
            return false;
        }
        if let Some(idx) = self
            .settings
            .motion
            .iter()
            .chain(&self.settings.actions)
            .position(|k| *k == code)
        {
            // A directed key should not turn into a centre tap when
            // the pointer leaves the game or has not yet entered it.
            self.held[idx] = down && (self.mouse.is_some() || !matches!(idx, 4 | 5 | 8));
            return true;
        }
        // Unmapped mouse buttons would make HWC cancel an active multitouch.
        (MOUSE..MOUSE + 8).contains(&code)
    }

    pub fn pad(&mut self, sample: Pad) {
        if !self.enabled {
            return;
        }
        if !self.wait_for_neutral && self.pad.menu != sample.menu {
            self.cursor_ready = false;
            self.click_ready = false;
            // Releasing LB during a drag must never press a game button or
            // resume movement with the same held controls.
            self.wait_for_neutral = !sample.menu;
        }
        if self.wait_for_neutral {
            self.pad = Pad::default();
            if sample.resting(&self.settings) {
                self.wait_for_neutral = false;
            }
            return;
        }
        if !sample.down(Button::A) && self.cursor_ready && sample.menu {
            self.click_ready = true;
        }
        self.pad = sample;
    }

    pub fn pointer(&self) -> Option<Point> {
        (self.enabled && self.pad.menu).then_some(self.cursor)
    }
    pub fn acknowledge_cursor(&mut self) {
        if self.pointer().is_some() {
            self.cursor_ready = true;
            self.click_ready = !self.pad.down(Button::A);
        }
    }
    pub fn is_moving_cursor(&self) -> bool {
        self.pointer().is_some() && self.pad.left.analog(&self.settings) != Point::default()
    }
    pub fn advance(&mut self, elapsed: Duration) {
        if self.pointer().is_none() {
            return;
        }
        let speed = self.area.short() * 1.25 * f64::from(self.settings.cursor_speed) / 100.;
        let delta = self
            .pad
            .left
            .analog(&self.settings)
            .scale(speed * elapsed.as_secs_f64().min(0.040));
        self.cursor = self.area.clip(self.cursor.offset(delta));
    }

    fn desired(&self) -> [Option<Contact>; CONTACTS] {
        let mut contacts = [None; CONTACTS];
        if !self.enabled {
            return contacts;
        }
        let pad = if self.pad.menu {
            Pad::default()
        } else {
            self.pad
        };
        let radius = self.area.short() * f64::from(self.settings.radius) / 100.;
        let anchor = |i: usize| {
            let [x, y] = self.settings.centers[i];
            self.area.at(x, y)
        };
        let stick = |i: usize, direction: Point| {
            let origin = anchor(i);
            Some(Contact {
                origin,
                point: self.area.clip(origin.offset(direction.scale(radius))),
            })
        };
        let [up, left, down, right, ..] = self.held;
        let walk = if up || left || down || right {
            Point(
                f64::from(u8::from(right)) - f64::from(u8::from(left)),
                f64::from(u8::from(down)) - f64::from(u8::from(up)),
            )
            .limited()
        } else {
            pad.left.analog(&self.settings)
        };
        if walk != Point::default() {
            contacts[0] = stick(0, walk);
        }
        let from_mouse = if let Some(Point(x, y)) = self.mouse {
            let Point(cx, cy) = self.area.center();
            Point((x - cx) / radius, (y - cy) / radius).limited()
        } else {
            Point::default()
        };
        for (i, &button) in self.settings.controller.iter().enumerate() {
            let key = self.held[i + 4];
            if !key && !pad.down(button) {
                continue;
            }
            contacts[i + 1] = if i < 2 {
                stick(
                    i + 1,
                    if key {
                        from_mouse
                    } else {
                        pad.right.analog(&self.settings)
                    },
                )
            } else {
                Some(Contact::here(anchor(i + 1)))
            };
        }
        if self.held[8] {
            contacts[DIRECT] = self.mouse.map(Contact::here);
        }
        if self.pad.menu && self.pad.down(Button::A) && self.cursor_ready && self.click_ready {
            contacts[MENU] = Some(Contact::here(self.cursor));
        }
        contacts
    }

    pub fn flush(&mut self, mut send: impl FnMut(Touch)) {
        let wanted = self.desired();
        // Release obsolete slots first, including on an LB mode change.
        for (i, previous) in self.sent.iter_mut().enumerate() {
            if previous.is_some() && wanted[i].is_none() {
                send(Touch::Up(i as i32));
                *previous = None;
            }
        }
        for (i, contact) in wanted.into_iter().enumerate() {
            let Some(Contact { origin, point }) = contact else {
                continue;
            };
            let slot = &mut self.sent[i];
            if slot.is_none() {
                send(Touch::Down(i as i32, origin));
                *slot = Some(origin);
            }
            if *slot != Some(point) {
                send(Touch::Drag(i as i32, point));
                *slot = Some(point);
            }
        }
    }
}

#[cfg(test)]
mod tests;
