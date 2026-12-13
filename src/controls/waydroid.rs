//! Manual, focused controls for Waydroid. No actions are timed or repeated.
//! The mapper knows only surface geometry and the state of physical controls.
mod bindings;
use super::{DEFAULT_PROFILE, Profile, keyboard_vector, parse_profile, stick_vector};
use crate::settings;
use bindings::Bindings;
use eframe::egui::{self, Key, Ui, Vec2, vec2};
use std::{
    io,
    time::{Duration, Instant},
};

const LAYOUT: &str = "waydroid-controls";
pub(crate) const F8: u32 = 66;
#[cfg(test)]
const KEY_1: u32 = 2;
const CURSOR_STEP: Duration = Duration::from_nanos(1_000_000_000 / 120);
pub(crate) const LEFT: u32 = 0x110;
pub(crate) const RIGHT: u32 = 0x111;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Layout {
    // Movement, primary, secondary, two auxiliary buttons. Integer percentages
    // of the content rectangle. The radius is relative to its shorter side.
    centers: [[u8; 2]; 5],
    radius: u8,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            centers: [[16, 76], [86, 74], [72, 81], [85, 91], [62, 86]],
            radius: 10,
        }
    }
}

impl Layout {
    fn encode(self) -> String {
        let mut s = self.radius.to_string();
        for [x, y] in self.centers {
            s.push_str(&format!(" {x} {y}"));
        }
        s + "\n"
    }

    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split_whitespace();
        let mut next = || fields.next()?.parse::<u8>().ok();
        let radius = next()?;
        if !(3..=25).contains(&radius) {
            return None;
        }
        let mut centers = [[0; 2]; 5];
        for (i, center) in centers.iter_mut().enumerate() {
            let margin = if i < 3 { radius } else { 1 };
            for v in center {
                *v = next()?;
                if !(margin..=100 - margin).contains(v) {
                    return None;
                }
            }
        }
        fields.next().is_none().then_some(Self { centers, radius })
    }

    fn load() -> Option<Self> {
        match settings::read(LAYOUT) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Self::default()),
            _ => None,
        }
    }
}

pub(super) struct Editor {
    layout: Layout,
    error: bool,
    bindings: Bindings,
    bindings_error: bool,
}

impl Editor {
    pub(super) fn load(profile: Profile) -> Self {
        let saved = Layout::load();
        let bindings = Bindings::load(profile);
        Self {
            layout: saved.unwrap_or_default(),
            error: saved.is_none(),
            bindings: bindings.unwrap_or_default(),
            bindings_error: bindings.is_none(),
        }
    }

    pub(super) fn conflict(&self, keys: [Key; 4]) -> Option<Key> {
        self.bindings.conflict(keys)
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, profile: Profile) {
        ui.strong("Waydroid · ручное управление");
        ui.label("В окне игры нажмите F8 или Start. При смене окна управление отключится. Перед вводом текста выключите его той же кнопкой.");
        self.bindings.edit(ui, profile, &mut self.bindings_error);
        ui.label(format!("Для движения используйте клавиши ниже или левый стик. Для касания и перетаскивания используйте {}. Удерживайте кнопку стика и задавайте направление мышью от центра окна или правым стиком.", self.bindings.desktop_label(4)));
        ui.label(format!("Первый стик — {}, второй — {}. Дополнительные кнопки — {} и {}. Для смены геймпада отпустите стики и нажмите Start на нужном контроллере.", self.bindings.label(0), self.bindings.label(1), self.bindings.label(2), self.bindings.label(3)));
        ui.label("Для меню удерживайте LB (L1). Перемещайте белый указатель левым стиком. Нажмите A (×) для касания или удерживайте для перетаскивания. Отпустите кнопки и верните стик в центр, чтобы продолжить движение персонажа.");
        ui.collapsing("Положение кнопок в игре", |ui| {
            let previous = self.layout;
            let mut save = false;
            for i in 0..self.layout.centers.len() {
                let margin = if i < 3 { self.layout.radius } else { 1 };
                ui.horizontal_wrapped(|ui| {
                    ui.label(if i == 0 { "Движение".into() } else { self.bindings.label(i - 1) });
                    for (axis, v) in ["X", "Y"].into_iter().zip(&mut self.layout.centers[i]) {
                        let response = ui.add(egui::DragValue::new(v).prefix(axis).suffix("%")
                            .range(margin..=100-margin).speed(0.25));
                        save |= response.drag_stopped() || (response.changed() && !response.dragged());
                    }
                });
            }
            let max = self.layout.centers[..3].iter().flatten().map(|&v| v.min(100-v))
                .min().unwrap_or(25).min(25);
            let slider = ui.add(egui::Slider::new(&mut self.layout.radius, 3..=max).text("Радиус, %"));
            save |= slider.drag_stopped() || (slider.changed() && !slider.dragged());
            if ui.button("Сбросить положение кнопок").clicked() {
                self.layout = Layout::default();
                save = true;
            }
            if save {
                self.error = settings::write(LAYOUT, &self.layout.encode()).is_err();
                if self.error { self.layout = previous; }
            }
            ui.label("Координаты отсчитываются от левого верхнего угла. Изменения применятся при следующем включении управления.");
        });
        if self.error {
            ui.label("Не удалось прочитать или сохранить раскладку Waydroid. Проверьте положение кнопок.");
        }
        ui.separator();
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pad {
    pub movement: Vec2,
    pub direction: Vec2,
    pub rt: bool,
    pub lt: bool,
    pub south: bool,
    pub east: bool,
    pub west: bool,
    pub north: bool,
    pub rb: bool,
    pub start: bool,
    pub menu: bool,
}

impl Pad {
    pub fn neutral(self, dead_zone: f32) -> bool {
        !self.rt
            && !self.lt
            && !self.south
            && !self.east
            && !self.west
            && !self.north
            && !self.rb
            && !self.start
            && !self.menu
            && self.movement.length() <= dead_zone
            && self.direction.length() <= dead_zone
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Contact {
    Down(u32, i32, i32),
    Motion(u32, i32, i32),
    Up(u32),
}

#[derive(Default)]
pub(crate) struct Manual {
    keys: [bool; 4],
    held: [bool; 5],
    cursor: Option<Vec2>,
    pad: Pad,
}

pub(crate) struct Mapper {
    layout: Layout,
    profile: Profile,
    bindings: Bindings,
    size: Vec2,
    input: Manual,
    // At most seven contacts. The remaining HWC slots are never allocated here.
    positions: [Option<(i32, i32)>; 7],
    pad_pointer: Vec2,
    stepped: Option<Instant>,
}

impl Mapper {
    pub fn load(width: u32, height: u32) -> Option<Self> {
        let profile = match settings::read("controls") {
            Ok(text) => parse_profile(&text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT_PROFILE,
            _ => return None,
        };
        Some(Self::new(
            profile,
            Layout::load()?,
            Bindings::load(profile)?,
            width,
            height,
        ))
    }

    fn new(profile: Profile, layout: Layout, bindings: Bindings, width: u32, height: u32) -> Self {
        Self {
            layout,
            profile,
            bindings,
            size: vec2(width as f32, height as f32),
            input: Manual::default(),
            positions: [None; 7],
            pad_pointer: vec2(width as f32, height as f32) * 0.5,
            stepped: None,
        }
    }

    pub fn dead_zone(&self) -> f32 {
        f32::from(self.profile.stick.dead_zone) / 100.0
    }

    pub fn key(&mut self, code: u32, pressed: bool) -> bool {
        if let Some(i) = self.profile.evdev().iter().position(|k| *k == code) {
            self.input.keys[i] = pressed;
            return true;
        }
        let handled = self
            .bindings
            .press(code, false, pressed, &mut self.input.held);
        if self.input.cursor.is_none() {
            self.bindings.leave(&mut self.input.held);
        }
        handled
    }

    pub fn pad(&mut self, pad: Pad) {
        self.input.pad = pad;
        if self.menu_stick().is_none_or(|s| s == Vec2::ZERO) {
            self.stepped = None;
        }
    }

    fn menu_stick(&self) -> Option<Vec2> {
        self.input
            .pad
            .menu
            .then(|| stick_vector(self.input.pad.movement, self.profile.stick))
    }

    pub fn menu_position(&self) -> Option<Vec2> {
        self.input.pad.menu.then_some(self.pad_pointer)
    }

    pub fn cursor_timeout(&self, now: Instant) -> Option<Duration> {
        self.stepped
            .map(|t| (t + CURSOR_STEP).saturating_duration_since(now))
    }

    // Integrate only the stick held by the player. A stall cannot produce a
    // delayed sweep, and no button presses are generated by the clock.
    pub fn advance_cursor(&mut self, now: Instant) -> bool {
        let Some(stick) = self.menu_stick().filter(|s| *s != Vec2::ZERO) else {
            return false;
        };
        let elapsed = now.saturating_duration_since(*self.stepped.get_or_insert(now));
        if elapsed < CURSOR_STEP {
            return false;
        }
        let seconds = elapsed.min(3 * CURSOR_STEP).as_secs_f32();
        let travel = self.size.x.min(self.size.y) * 1.25 * seconds;
        let desired = self.pad_pointer + stick * stick.length() * travel;
        let next = desired.clamp(Vec2::splat(8.0), self.size - Vec2::splat(9.0));
        let moved = self.pad_pointer.round() != next.round();
        self.stepped = (next != self.pad_pointer).then_some(now);
        self.pad_pointer = next;
        moved
    }
    pub fn pointer(&mut self, cursor: Option<Vec2>) {
        self.input.cursor = cursor;
        if cursor.is_none() {
            self.bindings.leave(&mut self.input.held);
        }
    }
    pub fn button(&mut self, button: u32, pressed: bool) -> bool {
        self.bindings
            .press(button, true, pressed, &mut self.input.held)
    }

    pub fn clear(&mut self) {
        self.input = Manual::default();
        self.stepped = None;
    }

    // One control owns one contact for its whole physical hold. A stick starts
    // at its fixed center, moves with the user's vector, and lifts on release.
    pub fn changes(&mut self, out: &mut Vec<Contact>) {
        let i = &self.input;
        // The shoulder button assigns the pad to the visible pointer only.
        // Do not turn the same motion or press into a second game action.
        let pad = if i.pad.menu { Pad::default() } else { i.pad };
        let mut movement = keyboard_vector(i.keys);
        if movement == Vec2::ZERO {
            movement = stick_vector(pad.movement, self.profile.stick);
        }
        let radius = f32::from(self.layout.radius) * self.size.x.min(self.size.y) * 0.01;
        let direction = stick_vector(pad.direction, self.profile.stick);
        let cursor = i.cursor.filter(|v| v.is_finite());
        let mouse = cursor.map_or(Vec2::ZERO, |p| {
            let delta = p - self.size * 0.5;
            delta / delta.length().max(radius)
        });
        let anchors = self
            .layout
            .centers
            .map(|[x, y]| self.size * vec2(f32::from(x), f32::from(y)) * 0.01);
        let [primary, secondary, first, second, direct] = i.held;
        let [pad_primary, pad_secondary, pad_first, pad_second] = self.bindings.actions(pad);
        let contacts = [
            (movement != Vec2::ZERO).then_some((anchors[0], movement)),
            (primary || pad_primary)
                .then_some((anchors[1], if primary { mouse } else { direction })),
            (secondary || pad_secondary)
                .then_some((anchors[2], if secondary { mouse } else { direction })),
            (first || pad_first).then_some((anchors[3], Vec2::ZERO)),
            (second || pad_second).then_some((anchors[4], Vec2::ZERO)),
            cursor.filter(|_| direct).map(|p| (p, Vec2::ZERO)),
            (i.pad.menu && i.pad.south).then_some((self.pad_pointer, Vec2::ZERO)),
        ];
        let pixel = |p: Vec2| {
            let p = p.round().clamp(Vec2::ZERO, self.size - Vec2::splat(1.0));
            (p.x as i32, p.y as i32)
        };
        for (slot, (old, next)) in self.positions.iter_mut().zip(contacts).enumerate() {
            let slot = slot as u32;
            let Some((origin, delta)) = next else {
                if old.take().is_some() {
                    out.push(Contact::Up(slot));
                }
                continue;
            };
            if old.is_none() {
                let (x, y) = pixel(origin);
                out.push(Contact::Down(slot, x, y));
                *old = Some((x, y));
            }
            let point = pixel(origin + delta * radius);
            if *old != Some(point) {
                out.push(Contact::Motion(slot, point.0, point.1));
                *old = Some(point);
            }
        }
    }
}

#[cfg(test)]
impl Mapper {
    pub(crate) fn for_test(width: u32, height: u32) -> Self {
        Self::new(
            DEFAULT_PROFILE,
            Layout::default(),
            Bindings::default(),
            width,
            height,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Contact::*, *};

    fn changes(m: &mut Mapper) -> Vec<Contact> {
        let mut events = Vec::new();
        m.changes(&mut events);
        events
    }

    #[test]
    fn layout_round_trip_confines_sticks_and_buttons_to_the_content() {
        let layout = Layout::default();
        assert_eq!(Layout::parse(&layout.encode()), Some(layout));
        for text in [
            "0 16 76 86 74 72 81 85 91 62 86",
            "10 9 76 86 74 72 81 85 91 62 86",
            "10 16 76 86 74 72 81 85 100 62 86",
            "10 16 76 86 74 72 81 85 91 62",
            "10 16 76 86 74 72 81 85 91 62 86 2",
        ] {
            assert!(Layout::parse(text).is_none());
        }
    }

    #[test]
    fn movement_and_mouse_have_independent_lifetimes_and_no_repeats() {
        let mut m = Mapper::for_test(1000, 500);
        assert!(m.key(17, true));
        assert_eq!(changes(&mut m), [Down(0, 160, 380), Motion(0, 160, 330)]);
        m.pointer(Some(vec2(800.0, 250.0)));
        assert!(changes(&mut m).is_empty());
        assert!(m.button(RIGHT, true));
        assert_eq!(changes(&mut m), [Down(1, 860, 370), Motion(1, 910, 370)]);
        assert!(m.key(32, true));
        assert_eq!(changes(&mut m), [Motion(0, 195, 345)]);
        assert!(m.key(32, true));
        assert!(changes(&mut m).is_empty());
        m.pointer(Some(vec2(500.0, 100.0)));
        assert_eq!(changes(&mut m), [Motion(1, 860, 320)]);
        m.pointer(None);
        assert_eq!(changes(&mut m), [Up(1)]);
        m.clear();
        assert_eq!(changes(&mut m), [Up(0)]);
        assert!(changes(&mut m).is_empty());
    }

    #[test]
    fn menu_stick_moves_only_its_pointer_and_never_generates_a_press() {
        let mut m = Mapper::for_test(1000, 500);
        let start = Instant::now();
        let mut pad = Pad {
            movement: Vec2::X,
            menu: true,
            ..Pad::default()
        };
        m.pad(pad);
        assert!(!m.advance_cursor(start));
        assert_eq!(m.cursor_timeout(start), Some(CURSOR_STEP));
        assert!(m.advance_cursor(start + Duration::from_secs(5)));
        // Even a long stall consumes at most three steps of held movement.
        assert_eq!(m.menu_position().unwrap().round(), vec2(516.0, 250.0));
        assert!(changes(&mut m).is_empty());
        pad.south = true;
        m.pad(pad);
        assert_eq!(changes(&mut m), [Down(6, 516, 250)]);
        m.pointer(Some(vec2(90.0, 80.0)));
        m.button(LEFT, true);
        assert_eq!(changes(&mut m), [Down(5, 90, 80)]);
        m.pointer(None);
        assert_eq!(changes(&mut m), [Up(5)]);
        assert!(m.advance_cursor(start + Duration::from_secs(5) + CURSOR_STEP));
        assert_eq!(changes(&mut m), [Motion(6, 521, 250)]);
        pad.movement = Vec2::ZERO;
        m.pad(pad);
        assert!(m.cursor_timeout(start).is_none());
        assert!(changes(&mut m).is_empty());
        m.pad(Pad::default());
        assert_eq!(changes(&mut m), [Up(6)]);
        assert!(m.menu_position().is_none());
    }

    #[test]
    fn controller_disconnect_keeps_held_keyboard_and_direct_drag() {
        let mut m = Mapper::for_test(1000, 500);
        m.pointer(Some(vec2(500.0, 290.0)));
        m.button(LEFT, true);
        m.key(KEY_1, true);
        m.pad(Pad {
            movement: Vec2::X,
            direction: -Vec2::Y,
            rt: true,
            lt: true,
            south: true,
            east: true,
            ..Pad::default()
        });
        assert_eq!(
            changes(&mut m),
            [
                Down(0, 160, 380),
                Motion(0, 210, 380),
                Down(1, 860, 370),
                Motion(1, 860, 320),
                Down(2, 720, 405),
                Motion(2, 720, 355),
                Down(3, 850, 455),
                Down(4, 620, 430),
                Down(5, 500, 290),
            ]
        );
        m.pad(Pad::default());
        assert_eq!(changes(&mut m), [Up(0), Up(1), Up(2), Up(4)]);
        m.pointer(Some(vec2(-10.0, 700.0)));
        assert_eq!(changes(&mut m), [Motion(5, 0, 499)]);
        m.clear();
        assert_eq!(changes(&mut m), [Up(3), Up(5)]);
    }

    #[test]
    fn custom_movement_uses_physical_keys_and_stick_calibration() {
        let p = parse_profile("I J K L 25 100").unwrap();
        let mut m = Mapper::new(p, Layout::default(), Bindings::default(), 1000, 500);
        assert!(!m.key(17, true));
        let pad = Pad {
            movement: vec2(0.2, 0.0),
            ..Pad::default()
        };
        assert!(pad.neutral(m.dead_zone()));
        m.pad(pad);
        assert!(changes(&mut m).is_empty());
        m.key(23, true);
        assert_eq!(changes(&mut m), [Down(0, 160, 380), Motion(0, 160, 330)]);
        m.pad(Pad {
            movement: -Vec2::X,
            ..pad
        });
        assert!(changes(&mut m).is_empty());
        m.key(23, false);
        assert_eq!(changes(&mut m), [Motion(0, 110, 380)]);
    }
}
