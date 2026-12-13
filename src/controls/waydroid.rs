//! Manual, focused controls for Waydroid. No actions are timed or repeated.
//! The mapper knows only surface geometry and the state of physical controls.
use super::{DEFAULT_PROFILE, Profile, keyboard_vector, parse_profile, stick_vector};
use crate::settings;
use eframe::egui::{self, Ui, Vec2, vec2};
use std::io;

const LAYOUT: &str = "waydroid-controls";
pub(crate) const F8: u32 = 66;
const SPACE: u32 = 57;
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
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
}

impl Default for Editor {
    fn default() -> Self {
        let saved = Layout::load();
        Self {
            layout: saved.unwrap_or_default(),
            error: saved.is_none(),
        }
    }
}

impl Editor {
    pub(super) fn ui(&mut self, ui: &mut Ui) {
        ui.strong("Waydroid · ручное управление");
        ui.label("В окне игры нажмите F8 или Start. При смене окна управление отключится. Перед вводом текста выключите его той же кнопкой.");
        ui.label("Движение — клавиши ниже или левый стик. ЛКМ — прямое касание и перетаскивание. Удерживайте ПКМ или пробел и указывайте направление мышью от центра экрана.");
        ui.label("На геймпаде удерживайте RT или LT и задавайте направление правым стиком. Кнопки 1 и 2 соответствуют A и B. Для смены геймпада отпустите стики и нажмите Start на нужном контроллере.");
        ui.collapsing("Положение кнопок в игре", |ui| {
            let previous = self.layout;
            let mut save = false;
            for (i, name) in ["Движение","ПКМ / RT","Пробел / LT","1 / A","2 / B"].iter().enumerate() {
                let margin = if i < 3 { self.layout.radius } else { 1 };
                ui.horizontal_wrapped(|ui| {
                    ui.label(*name);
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
    pub primary: bool,
    pub secondary: bool,
    pub first: bool,
    pub second: bool,
    pub start: bool,
}

impl Pad {
    pub fn neutral(self, dead_zone: f32) -> bool {
        !self.primary
            && !self.secondary
            && !self.first
            && !self.second
            && !self.start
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
    primary: bool,
    secondary: bool,
    first: bool,
    second: bool,
    direct: bool,
    cursor: Option<Vec2>,
    pad: Pad,
}

pub(crate) struct Mapper {
    layout: Layout,
    profile: Profile,
    size: Vec2,
    input: Manual,
    // At most six contacts. The other four HWC slots are never allocated here.
    positions: [Option<(i32, i32)>; 6],
}

impl Mapper {
    pub fn load(width: u32, height: u32) -> Option<Self> {
        let profile = match settings::read("controls") {
            Ok(text) => parse_profile(&text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT_PROFILE,
            _ => return None,
        };
        Some(Self::new(profile, Layout::load()?, width, height))
    }

    fn new(profile: Profile, layout: Layout, width: u32, height: u32) -> Self {
        Self {
            layout,
            profile,
            size: vec2(width as f32, height as f32),
            input: Manual::default(),
            positions: [None; 6],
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
        match code {
            SPACE => self.input.secondary = pressed,
            KEY_1 => self.input.first = pressed,
            KEY_2 => self.input.second = pressed,
            _ => return false,
        }
        true
    }

    pub fn pad(&mut self, pad: Pad) {
        self.input.pad = pad;
    }
    pub fn pointer(&mut self, cursor: Option<Vec2>) {
        self.input.cursor = cursor;
        if cursor.is_none() {
            self.input.direct = false;
            self.input.primary = false;
        }
    }
    pub fn button(&mut self, button: u32, pressed: bool) -> bool {
        match button {
            LEFT => self.input.direct = pressed,
            RIGHT => self.input.primary = pressed,
            _ => return false,
        }
        true
    }

    pub fn clear(&mut self) {
        self.input = Manual::default();
    }

    // One control owns one contact for its whole physical hold. A stick starts
    // at its fixed center, moves with the user's vector, and lifts on release.
    pub fn changes(&mut self, out: &mut Vec<Contact>) {
        let i = &self.input;
        let mut movement = keyboard_vector(i.keys);
        if movement == Vec2::ZERO {
            movement = stick_vector(i.pad.movement, self.profile.stick);
        }
        let radius = f32::from(self.layout.radius) * self.size.x.min(self.size.y) * 0.01;
        let direction = stick_vector(i.pad.direction, self.profile.stick);
        let cursor = i.cursor.filter(|v| v.is_finite());
        let mouse = cursor.map_or(Vec2::ZERO, |p| {
            let delta = p - self.size * 0.5;
            delta / delta.length().max(radius)
        });
        let anchors = self
            .layout
            .centers
            .map(|[x, y]| self.size * vec2(f32::from(x), f32::from(y)) * 0.01);
        let primary = i.primary || i.pad.primary;
        let secondary = i.secondary || i.pad.secondary;
        let contacts = [
            (movement != Vec2::ZERO).then_some((anchors[0], movement)),
            primary.then_some((anchors[1], if i.primary { mouse } else { direction })),
            secondary.then_some((anchors[2], if i.secondary { mouse } else { direction })),
            (i.first || i.pad.first).then_some((anchors[3], Vec2::ZERO)),
            (i.second || i.pad.second).then_some((anchors[4], Vec2::ZERO)),
            cursor.filter(|_| i.direct).map(|p| (p, Vec2::ZERO)),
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
        Self::new(DEFAULT_PROFILE, Layout::default(), width, height)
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
    fn controller_disconnect_keeps_held_keyboard_and_direct_drag() {
        let mut m = Mapper::for_test(1000, 500);
        m.pointer(Some(vec2(500.0, 290.0)));
        m.button(LEFT, true);
        m.key(KEY_1, true);
        m.pad(Pad {
            movement: Vec2::X,
            direction: -Vec2::Y,
            primary: true,
            secondary: true,
            first: true,
            second: true,
            start: false,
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
        let mut m = Mapper::new(p, Layout::default(), 1000, 500);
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
