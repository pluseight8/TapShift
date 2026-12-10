use std::{io, time::Duration};

use crate::settings;

use eframe::egui::{Event, Key, Sense, Ui, Vec2, vec2};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs, GilrsBuilder};

const WASD: [Key; 4] = [Key::W, Key::A, Key::S, Key::D];
const ARROWS: [Key; 4] = [
    Key::ArrowUp,
    Key::ArrowLeft,
    Key::ArrowDown,
    Key::ArrowRight,
];
const DIRECTIONS: [&str; 4] = ["Вверх", "Влево", "Вниз", "Вправо"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stick {
    dead_zone: u8,
    sensitivity: u8,
}

const DEFAULT_STICK: Stick = Stick {
    dead_zone: 15,
    sensitivity: 100,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Profile {
    bindings: [Key; 4],
    stick: Stick,
}

const DEFAULT_PROFILE: Profile = Profile {
    bindings: WASD,
    stick: DEFAULT_STICK,
};

fn bindable(key: Key) -> bool {
    ARROWS.contains(&key)
        || (key.name().len() == 1 && key.name().as_bytes()[0].is_ascii_uppercase())
}

fn parse_profile(text: &str) -> Option<Profile> {
    let mut keys = text.split_whitespace();
    let mut bindings = WASD;
    for i in 0..bindings.len() {
        let key = Key::from_name(keys.next()?)?;
        if !bindable(key) || bindings[..i].contains(&key) {
            return None;
        }
        bindings[i] = key;
    }
    let stick = match (keys.next(), keys.next(), keys.next()) {
        (None, None, None) => DEFAULT_STICK,
        (Some(dead_zone), Some(sensitivity), None) => {
            let dead_zone = dead_zone.parse().ok()?;
            let sensitivity = sensitivity.parse().ok()?;
            if !(0..=45).contains(&dead_zone) || !(50..=200).contains(&sensitivity) {
                return None;
            }
            Stick {
                dead_zone,
                sensitivity,
            }
        }
        _ => return None,
    };
    Some(Profile { bindings, stick })
}

fn save_profile(profile: Profile) -> io::Result<()> {
    settings::write(
        "controls",
        &format!(
            "{}\n{} {}\n",
            profile.bindings.map(Key::name).join(" "),
            profile.stick.dead_zone,
            profile.stick.sensitivity,
        ),
    )
}

/// Android screen coordinates and the preview both grow downwards on the Y axis.
fn keyboard_vector(held: [bool; 4]) -> Vec2 {
    let [up, left, down, right] = held.map(|down| f32::from(u8::from(down)));
    vec2(right - left, down - up).normalized()
}

fn stick_vector(raw: Vec2, settings: Stick) -> Vec2 {
    let dead_zone = f32::from(settings.dead_zone) / 100.0;
    let length = raw.length();
    if !length.is_finite() || length <= dead_zone {
        return Vec2::ZERO;
    }
    let sensitivity = f32::from(settings.sensitivity) / 100.0;
    let magnitude = ((length.min(1.0) - dead_zone) / (1.0 - dead_zone) * sensitivity).min(1.0);
    raw / length * magnitude
}

pub struct Controls {
    profile: Profile,
    stick_preview: Stick,
    held: [bool; 4],
    capture: Option<usize>,
    notice: String,
    pads: Option<Result<Gilrs, String>>,
    pad_id: Option<GamepadId>,
    pad_armed: bool,
}

impl Default for Controls {
    fn default() -> Self {
        let (profile, notice) = match settings::read("controls") {
            Ok(text) => match parse_profile(&text) {
                Some(profile) => (profile, String::new()),
                None => (
                    DEFAULT_PROFILE,
                    "Профиль управления не прочитан. Используются исходные настройки.".into(),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (DEFAULT_PROFILE, String::new()),
            Err(e) => (
                DEFAULT_PROFILE,
                format!("Не удалось прочитать профиль управления: {e}"),
            ),
        };
        Self {
            profile,
            stick_preview: profile.stick,
            notice,
            held: [false; 4],
            capture: None,
            pads: None,
            pad_id: None,
            pad_armed: false,
        }
    }
}

impl Controls {
    /// Clear active inputs on hide or focus loss while keeping one device monitor per app.
    pub fn deactivate(&mut self) {
        self.held = [false; 4];
        self.capture = None;
        self.pad_armed = false;
        self.stick_preview = self.profile.stick;
    }

    fn set_keys(&mut self, keys: [Key; 4]) {
        self.capture = None;
        self.held = [false; 4];
        let profile = Profile {
            bindings: keys,
            ..self.profile
        };
        self.apply(profile);
    }

    fn apply(&mut self, profile: Profile) {
        if profile == self.profile {
            self.notice.clear();
            return;
        }
        match save_profile(profile) {
            Ok(()) => {
                self.profile = profile;
                self.notice.clear();
            }
            Err(error) => {
                self.stick_preview = self.profile.stick;
                self.notice = format!("Не удалось сохранить профиль управления: {error}");
            }
        }
    }

    fn edit_stick(&mut self, ui: &mut Ui) {
        let changed = ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 70.0).clamp(36.0, 164.0);
                let mut changed = false;
                for (value, range, label) in [
                    (&mut self.stick_preview.dead_zone, 0..=45, "Мёртвая зона"),
                    (
                        &mut self.stick_preview.sensitivity,
                        50..=200,
                        "Чувствительность стика",
                    ),
                ] {
                    let label = ui.label(label);
                    let slider = ui
                        .add(
                            eframe::egui::Slider::new(value, range)
                                .suffix("%")
                                .trailing_fill(true),
                        )
                        .labelled_by(label.id);
                    changed |= slider.drag_stopped() || (slider.changed() && !slider.dragged());
                }
                changed
            })
            .inner;
        if changed {
            self.apply(Profile {
                stick: self.stick_preview,
                ..self.profile
            });
        }
    }

    fn on_key(&mut self, key: Key, pressed: bool) {
        if let Some(i) = self.capture {
            if !pressed {
                return;
            }
            if key == Key::Escape {
                self.capture = None;
                self.notice.clear();
            } else if bindable(key) {
                if self
                    .profile
                    .bindings
                    .iter()
                    .enumerate()
                    .any(|(j, &other)| i != j && key == other)
                {
                    self.notice = "Клавиша уже назначена другому направлению.".into();
                } else {
                    let mut keys = self.profile.bindings;
                    keys[i] = key;
                    self.set_keys(keys);
                }
            }
        } else if let Some(index) = self.profile.bindings.iter().position(|&b| b == key) {
            self.held[index] = pressed;
        }
    }

    fn key_editor(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (i, label) in DIRECTIONS.iter().enumerate() {
                let binding = if self.capture == Some(i) {
                    "…"
                } else {
                    self.profile.bindings[i].symbol_or_name()
                };
                if ui.button(format!("{label} {binding}")).clicked() {
                    self.capture = Some(i);
                    self.held = [false; 4];
                    self.notice.clear();
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Раскладка");
            if ui
                .selectable_label(self.profile.bindings == WASD, "WASD")
                .clicked()
            {
                self.set_keys(WASD);
            }
            if ui
                .selectable_label(self.profile.bindings == ARROWS, "Стрелки")
                .clicked()
            {
                self.set_keys(ARROWS);
            }
        });
        if self.capture.is_some() {
            ui.label("Нажмите букву A–Z или стрелку. Esc отменяет назначение.");
        }
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
    }

    fn gamepad(&mut self, ui: &mut Ui, focused: bool) -> (Vec2, bool) {
        let pads = self.pads.get_or_insert_with(|| {
            GilrsBuilder::new()
                .with_force_feedback(false)
                .with_default_filters(false)
                .build()
                .map_err(|e| e.to_string())
        });
        let pads = match pads {
            Ok(pads) => pads,
            Err(error) => {
                ui.label(format!("Геймпад недоступен: {error}"));
                return (Vec2::ZERO, false);
            }
        };
        // gilrs updates its cached device state as the driver queue is drained.
        while let Some(event) = pads.next_event() {
            if Some(event.id) == self.pad_id && matches!(event.event, EventType::Disconnected) {
                self.pad_armed = false;
            }
        }
        pads.inc();
        let Some((id, pad)) = pads.gamepads().next() else {
            self.pad_id = None;
            self.pad_armed = false;
            ui.label("Геймпад не подключён");
            if focused {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
            return (Vec2::ZERO, false);
        };
        ui.label(format!("Геймпад · {}", pad.name()));
        if self.pad_id != Some(id) || !focused {
            self.pad_armed = false;
            self.pad_id = Some(id);
        }
        if !focused {
            return (Vec2::ZERO, false);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(8));
        let stick = stick_vector(
            vec2(pad.value(Axis::LeftStickX), -pad.value(Axis::LeftStickY)),
            self.stick_preview,
        );
        let pressed = pad.is_pressed(Button::South);
        // Reconnecting or returning to the window requires a neutral sample first.
        self.pad_armed |= stick == Vec2::ZERO && !pressed;
        if self.pad_armed {
            (stick, pressed)
        } else {
            ui.label("Для начала проверки отпустите левый стик и нижнюю кнопку.");
            (Vec2::ZERO, false)
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let focused = ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::WindowFocused(false) => {
                        self.deactivate();
                    }
                    Event::Key {
                        physical_key: Some(key),
                        pressed,
                        repeat: false,
                        ..
                    } if input.focused => {
                        self.on_key(*key, *pressed);
                    }
                    _ => {}
                }
            }
            input.focused
        });
        if !focused {
            self.deactivate();
        }
        self.key_editor(ui);
        ui.collapsing("Настройки стика", |ui| self.edit_stick(ui));
        let (stick, pad_button) = self.gamepad(ui, focused);
        let keys = keyboard_vector(self.held);
        let movement = if keys != Vec2::ZERO { keys } else { stick };
        let (response, painter) =
            ui.allocate_painter(vec2(ui.available_width(), 60.0), Sense::click_and_drag());
        let rect = response.rect;
        let visuals = ui.visuals();
        painter.rect_filled(rect, 5.0, visuals.extreme_bg_color);
        let center = rect.center();
        painter.circle_stroke(center, 20.0, visuals.widgets.noninteractive.bg_stroke);
        painter.circle_filled(
            center + movement * 20.0,
            4.5,
            visuals.selection.stroke.color,
        );
        let pointer = response
            .hover_pos()
            .filter(|pos| focused && rect.contains(*pos));
        if let Some(pos) = pointer {
            painter.circle_stroke(pos, 6.0, (1.5, visuals.text_color()));
            let rel = (pos - rect.min) / rect.size();
            let pressed = ui.input(|i| i.pointer.primary_down());
            ui.label(format!(
                "Указатель  {:.0}% · {:.0}%    ЛКМ {}",
                rel.x * 100.0,
                rel.y * 100.0,
                if pressed {
                    "нажата"
                } else {
                    "отпущена"
                }
            ));
        } else {
            ui.label("Наведите мышь на поле для проверки ЛКМ.");
        }
        if self.pad_id.is_some() {
            ui.label(if pad_button {
                "Нижняя кнопка геймпада нажата"
            } else {
                "Нижняя кнопка геймпада отпущена"
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_accept_four_distinct_physical_keys() {
        assert_eq!(
            parse_profile("Up Left Down Right\n"),
            Some(Profile {
                bindings: ARROWS,
                ..DEFAULT_PROFILE
            })
        );
        assert_eq!(
            parse_profile("I J K L"),
            Some(Profile {
                bindings: [Key::I, Key::J, Key::K, Key::L],
                ..DEFAULT_PROFILE
            })
        );
        for invalid in [
            "W A S A",
            "W A S",
            "W A S D X",
            "F11 A S D",
            "W A S D 46 100",
            "W A S D 15 49",
        ] {
            assert_eq!(parse_profile(invalid), None);
        }
    }

    #[test]
    fn focus_loss_releases_keys_and_cancels_pending_rebind() {
        let mut controls = Controls {
            profile: DEFAULT_PROFILE,
            ..Controls::default()
        };
        controls.on_key(Key::W, true);
        assert_eq!(keyboard_vector(controls.held), vec2(0.0, -1.0));
        controls.capture = Some(0);
        controls.on_key(Key::A, true);
        assert_eq!(controls.profile.bindings, WASD);
        assert!(!controls.notice.is_empty());
        controls.deactivate();
        assert_eq!(keyboard_vector(controls.held), Vec2::ZERO);
        assert_eq!(controls.capture, None);
    }

    #[test]
    fn old_profiles_load_and_custom_sticks_apply_their_scale() {
        assert_eq!(parse_profile("W A S D"), Some(DEFAULT_PROFILE));
        let profile = parse_profile("W A S D\n25 150\n").unwrap();
        assert_eq!(
            profile.stick,
            Stick {
                dead_zone: 25,
                sensitivity: 150
            }
        );
        assert_eq!(stick_vector(vec2(0.25, 0.0), profile.stick), Vec2::ZERO);
        assert_eq!(stick_vector(vec2(0.75, 0.0), profile.stick), vec2(1.0, 0.0));
    }

    #[test]
    fn motion_is_bounded_and_opposite_keys_cancel() {
        assert_eq!(keyboard_vector([true; 4]), Vec2::ZERO);
        let diagonal = keyboard_vector([true, true, false, false]);
        assert!(diagonal.x < 0.0 && diagonal.y < 0.0 && (diagonal.length() - 1.0).abs() < 1e-6);
        assert_eq!(stick_vector(vec2(0.15, 0.0), DEFAULT_STICK), Vec2::ZERO);
        assert_eq!(stick_vector(vec2(f32::NAN, 1.0), DEFAULT_STICK), Vec2::ZERO);
        assert!((stick_vector(vec2(0.575, 0.0), DEFAULT_STICK).x - 0.5).abs() < 1e-6);
        assert!((stick_vector(vec2(1.0, -1.0), DEFAULT_STICK).length() - 1.0).abs() < 1e-6);
    }
}
