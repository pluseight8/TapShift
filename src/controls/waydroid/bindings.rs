//! One physical control per action. Evdev numbers are only accepted from
//! the same small allowlist used by the editor. System keys are never bound.
use super::{LEFT, Pad, Profile, RIGHT};
use crate::{controls::evdev_key, settings};
use eframe::egui::{self, Key, Ui};
use std::io;

const FILE: &str = "waydroid-buttons";
const DIRECT: usize = 4;
const ACTIONS: [&str; 5] = [
    "Первый стик",
    "Второй стик",
    "Кнопка 1",
    "Кнопка 2",
    "Касание курсором",
];

fn desktop_choices() -> impl Iterator<Item = (u32, &'static str)> {
    [
        (LEFT, "ЛКМ"),
        (RIGHT, "ПКМ"),
        (0x112, "Средняя"),
        (0x113, "Мышь 4"),
        (0x114, "Мышь 5"),
    ]
    .into_iter()
    .chain(Key::ALL.iter().copied().filter_map(|key| {
        let name = match key {
            Key::Space => "Пробел",
            _ if key.name().len() == 1 => key.name(),
            _ => return None,
        };
        Some((evdev_key(key)?, name))
    }))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Rt,
    Lt,
    A,
    B,
    X,
    Y,
    Rb,
}

const PAD_CHOICES: [(Button, &str); 7] = [
    (Button::Rt, "RT"),
    (Button::Lt, "LT"),
    (Button::A, "A"),
    (Button::B, "B"),
    (Button::X, "X"),
    (Button::Y, "Y"),
    (Button::Rb, "RB"),
];

impl Button {
    fn name(self) -> &'static str {
        PAD_CHOICES.iter().find(|(b, _)| *b == self).unwrap().1
    }

    fn pressed(self, pad: Pad) -> bool {
        match self {
            Self::Rt => pad.rt,
            Self::Lt => pad.lt,
            Self::A => pad.south,
            Self::B => pad.east,
            Self::X => pad.west,
            Self::Y => pad.north,
            Self::Rb => pad.rb,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Bindings {
    desktop: [u32; 5],
    pad: [Button; 4],
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            desktop: [RIGHT, 57, 2, 3, LEFT],
            pad: [Button::Rt, Button::Lt, Button::A, Button::B],
        }
    }
}

fn assign<T: Copy + Eq>(list: &mut [T], index: usize, value: T) {
    if let Some(other) = list.iter().position(|&x| x == value) {
        list.swap(index, other);
    } else {
        list[index] = value;
    }
}

impl Bindings {
    fn parse(text: &str, profile: Profile) -> Option<Self> {
        let mut fields = text.split_whitespace();
        if fields.next()? != "v1" {
            return None;
        }
        let mut next = Self::default();
        for i in 0..next.desktop.len() {
            let code = fields.next()?.parse().ok()?;
            if !desktop_choices().any(|(c, _)| c == code)
                || profile.evdev().contains(&code)
                || next.desktop[..i].contains(&code)
                || i == DIRECT && code < LEFT
            {
                return None;
            }
            next.desktop[i] = code;
        }
        for i in 0..next.pad.len() {
            let label = fields.next()?;
            let button = PAD_CHOICES.iter().find(|(_, name)| *name == label)?.0;
            if next.pad[..i].contains(&button) {
                return None;
            }
            next.pad[i] = button;
        }
        fields.next().is_none().then_some(next)
    }

    fn encode(self) -> String {
        let keys = self.desktop.map(|code| code.to_string()).join(" ");
        let pad = self.pad.map(Button::name).join(" ");
        format!("v1 {keys} {pad}\n")
    }

    pub(super) fn load(profile: Profile) -> Option<Self> {
        match settings::read(FILE) {
            Ok(text) => Self::parse(&text, profile),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Self::default()),
            _ => None,
        }
    }

    pub(super) fn conflict(self, keys: [Key; 4]) -> Option<Key> {
        keys.into_iter()
            .find(|&key| evdev_key(key).is_some_and(|code| self.desktop.contains(&code)))
    }

    pub(super) fn press(self, code: u32, mouse: bool, down: bool, held: &mut [bool; 5]) -> bool {
        if (code >= LEFT) != mouse {
            return false;
        }
        let Some(i) = self.desktop.iter().position(|&c| c == code) else {
            return false;
        };
        held[i] = down;
        true
    }

    pub(super) fn leave(self, held: &mut [bool; 5]) {
        // A direction key used outside the window must not move an active
        // contact to the center or start moving again on re-entry.
        for (i, code) in self.desktop.into_iter().enumerate() {
            if i < 2 || code >= LEFT {
                held[i] = false;
            }
        }
    }

    pub(super) fn actions(self, pad: Pad) -> [bool; 4] {
        self.pad.map(|button| button.pressed(pad))
    }

    pub(super) fn desktop_label(self, i: usize) -> &'static str {
        desktop_choices()
            .find(|(code, _)| *code == self.desktop[i])
            .unwrap()
            .1
    }

    pub(super) fn label(self, i: usize) -> String {
        format!("{} / {}", self.desktop_label(i), self.pad[i].name())
    }

    fn rebind(mut self, index: usize, code: u32) -> Option<Self> {
        assign(&mut self.desktop, index, code);
        (self.desktop[DIRECT] >= LEFT).then_some(self)
    }

    pub(super) fn edit(&mut self, ui: &mut Ui, profile: Profile, error: &mut bool) {
        ui.collapsing("Назначение кнопок", |ui| {
            let mut next = *self;
            ui.label("Если кнопка занята, действия поменяются местами. Для ввода с клавиатуры используется физическая раскладка. Касание курсором требует кнопки мыши.");
            for (i, action) in ACTIONS.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(*action);
                    egui::ComboBox::from_id_salt(("desktop", i))
                        .selected_text(self.desktop_label(i))
                        .width(100.0)
                        .show_ui(ui, |ui| {
                            for (code, name) in desktop_choices() {
                                if profile.evdev().contains(&code) { continue; }
                                if let Some(candidate) = self.rebind(i, code)
                                    && ui.selectable_label(self.desktop[i] == code, name).clicked()
                                {
                                    next = candidate;
                                }
                            }
                        });
                    if i != DIRECT {
                        egui::ComboBox::from_id_salt(("pad", i))
                            .selected_text(self.pad[i].name())
                            .width(64.0)
                            .show_ui(ui, |ui| {
                                for (button, name) in PAD_CHOICES {
                                    if ui.selectable_label(self.pad[i] == button, name).clicked() {
                                        assign(&mut next.pad, i, button);
                                    }
                                }
                            });
                    }
                });
            }
            let reset = ui.button("Сбросить назначения кнопок").clicked();
            if reset { next = Self::default(); }
            if reset || next != *self {
                *error = settings::write(FILE, &next.encode()).is_err();
                if !*error { *self = next; }
            }
            ui.label("Изменения вступят в силу при следующем включении управления. Start, F8 и управление указателем через LB + A остаются прежними.");
        });
        if *error {
            ui.label("Не удалось прочитать или сохранить назначения. Проверьте кнопки или сбросьте назначения, затем включите управление снова.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{
        DEFAULT_PROFILE, WASD, parse_profile,
        waydroid::{Contact::*, F8, Mapper},
    };

    #[test]
    fn button_profiles_require_one_safe_input_per_action() {
        let current = Bindings::default();
        assert_eq!(current.encode(), "v1 273 57 2 3 272 RT LT A B\n");
        assert_eq!(
            Bindings::parse(&current.encode(), DEFAULT_PROFILE),
            Some(current)
        );
        let moved = "v1 17 57 2 3 272 X LT RB Y";
        assert!(Bindings::parse(moved, DEFAULT_PROFILE).is_none());
        let arrows = parse_profile("Up Left Down Right").unwrap();
        let buttons = Bindings::parse(moved, arrows).unwrap();
        assert_eq!(buttons.conflict(WASD), Some(Key::W));
        assert_eq!(buttons.conflict(arrows.bindings), None);
        for invalid in [
            "",
            "v2 273 57 2 3 272 RT LT A B",
            "v1 273 57 2 3 272 RT LT A",
            "v1 273 57 2 3 272 RT LT A B X",
            "v1 273 57 2 3 272 RT LT A A",
            "v1 273 57 2 3 272 RT LT LB B",
            "v1 273 57 2 3 272 RT LT Start B",
            "v1 273 57 2 3 16 RT LT A B",
            "v1 273 57 2 2 272 RT LT A B",
            "v1 273 66 2 3 272 RT LT A B",
            "v1 273 57 125 3 272 RT LT A B",
            "v1 273 57 2 3 4294967296 RT LT A B",
        ] {
            assert!(
                Bindings::parse(invalid, DEFAULT_PROFILE).is_none(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn editor_only_offers_round_tripping_unique_assignments() {
        let base = Bindings::default();
        let mut codes = std::collections::HashSet::new();
        for (code, _) in desktop_choices() {
            assert!(codes.insert(code));
            if DEFAULT_PROFILE.evdev().contains(&code) {
                continue;
            }
            for i in 0..5 {
                if let Some(b) = base.rebind(i, code) {
                    assert_eq!(b.desktop[i], code);
                    assert_eq!(Bindings::parse(&b.encode(), DEFAULT_PROFILE), Some(b));
                }
            }
        }
        assert_eq!(codes.len(), 5 + 26 + 10 + 1);
        assert!(!codes.contains(&F8));
        assert_eq!(
            base.rebind(0, LEFT).unwrap().desktop,
            [LEFT, 57, 2, 3, RIGHT]
        );
        assert!(base.rebind(1, LEFT).is_none());
        for index in 0..4 {
            for (button, _) in PAD_CHOICES {
                let mut b = base;
                assign(&mut b.pad, index, button);
                assert_eq!(b.pad[index], button);
                assert_eq!(Bindings::parse(&b.encode(), DEFAULT_PROFILE), Some(b));
            }
        }
    }

    fn mapped() -> Mapper {
        let mut m = Mapper::for_test(1000, 500);
        m.bindings = Bindings::parse("v1 272 16 275 18 273 RB X Y B", DEFAULT_PROFILE).unwrap();
        m
    }

    #[test]
    fn custom_mouse_and_key_contacts_end_on_leave_without_cancelling_other_keys() {
        let mut m = mapped();
        let mut out = vec![];
        assert!(!m.key(2, true));
        assert!(!m.key(LEFT, true));
        assert!(!m.button(16, true));
        assert!(m.key(16, true)); // no mouse focus
        m.pointer(Some(egui::vec2(850., 250.)));
        m.changes(&mut out);
        assert!(out.is_empty());
        assert!(m.key(16, false));
        assert!(m.button(LEFT, true));
        assert!(m.key(16, true));
        assert!(m.button(275, true));
        assert!(m.key(18, true));
        assert!(m.button(RIGHT, true));
        m.changes(&mut out);
        assert_eq!(
            out,
            [
                Down(1, 860, 370),
                Motion(1, 910, 370),
                Down(2, 720, 405),
                Motion(2, 770, 405),
                Down(3, 850, 455),
                Down(4, 620, 430),
                Down(5, 850, 250),
            ]
        );
        out.clear();
        m.pointer(None);
        m.changes(&mut out);
        assert_eq!(out, [Up(1), Up(2), Up(3), Up(5)]);
        out.clear();
        m.pointer(Some(egui::vec2(450., 300.)));
        m.changes(&mut out);
        assert!(out.is_empty());
        m.key(18, false);
        m.changes(&mut out);
        assert_eq!(out, [Up(4)]);
    }

    #[test]
    fn custom_controller_uses_new_buttons_but_menu_click_stays_on_south() {
        let mut m = mapped();
        let mut out = vec![];
        let pad = Pad {
            rt: true,
            lt: true,
            south: true,
            ..Pad::default()
        };
        m.pad(pad);
        m.changes(&mut out);
        assert!(out.is_empty());
        let pad = Pad {
            direction: egui::Vec2::Y,
            rb: true,
            west: true,
            north: true,
            east: true,
            ..Pad::default()
        };
        assert!(!pad.neutral(m.dead_zone()));
        m.pad(pad);
        m.changes(&mut out);
        assert_eq!(
            out,
            [
                Down(1, 860, 370),
                Motion(1, 860, 420),
                Down(2, 720, 405),
                Motion(2, 720, 455),
                Down(3, 850, 455),
                Down(4, 620, 430)
            ]
        );
        out.clear();
        m.pad(Pad { menu: true, ..pad });
        m.changes(&mut out);
        assert_eq!(out, [Up(1), Up(2), Up(3), Up(4)]);
        out.clear();
        m.pad(Pad {
            menu: true,
            south: true,
            ..Pad::default()
        });
        m.changes(&mut out);
        assert_eq!(out, [Down(6, 500, 250)]);
    }
}
