use std::{env, fs, io, io::Write, path::PathBuf, time::Duration};

use eframe::egui::{Color32, Event, Key, Sense, Ui, Vec2, vec2};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs, GilrsBuilder};

const WASD: [Key; 4] = [Key::W, Key::A, Key::S, Key::D];
const ARROWS: [Key; 4] = [
    Key::ArrowUp,
    Key::ArrowLeft,
    Key::ArrowDown,
    Key::ArrowRight,
];
const DIRECTIONS: [&str; 4] = ["Вверх", "Влево", "Вниз", "Вправо"];
const DEAD_ZONE: f32 = 0.15;

fn profile_path() -> io::Result<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(target_os = "windows"))]
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.map(|path| path.join("TapShift").join("controls"))
        .ok_or_else(|| io::Error::other("не найден каталог настроек пользователя"))
}

fn bindable(key: Key) -> bool {
    ARROWS.contains(&key)
        || (key.name().len() == 1 && key.name().as_bytes()[0].is_ascii_uppercase())
}

fn parse_profile(text: &str) -> Option<[Key; 4]> {
    let mut keys = text.split_whitespace();
    let mut bindings = WASD;
    for i in 0..bindings.len() {
        let key = Key::from_name(keys.next()?)?;
        if !bindable(key) || bindings[..i].contains(&key) {
            return None;
        }
        bindings[i] = key;
    }
    keys.next().is_none().then_some(bindings)
}

fn save_profile(bindings: [Key; 4]) -> io::Result<()> {
    let path = profile_path()?;
    let dir = path.parent().expect("profile path includes a file name");
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(tmp, "{}", bindings.map(Key::name).join(" "))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

/// Android screen coordinates and the preview both grow downwards on the Y axis.
fn keyboard_vector(held: [bool; 4]) -> Vec2 {
    let [up, left, down, right] = held.map(|down| f32::from(u8::from(down)));
    vec2(right - left, down - up).normalized()
}

fn stick_vector(raw: Vec2) -> Vec2 {
    let length = raw.length();
    if !length.is_finite() || length <= DEAD_ZONE {
        return Vec2::ZERO;
    }
    raw / length * ((length.min(1.0) - DEAD_ZONE) / (1.0 - DEAD_ZONE))
}

pub struct Controls {
    bindings: [Key; 4],
    held: [bool; 4],
    capture: Option<usize>,
    notice: String,
    pads: Option<Result<Gilrs, String>>,
    pad_id: Option<GamepadId>,
    pad_armed: bool,
}

impl Default for Controls {
    fn default() -> Self {
        let read = profile_path().and_then(fs::read_to_string);
        let (bindings, notice) = match read {
            Ok(text) => match parse_profile(&text) {
                Some(keys) => (keys, String::new()),
                None => (
                    WASD,
                    "В профиле недопустимые клавиши. Выбрана раскладка WASD.".into(),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (WASD, String::new()),
            Err(e) => (WASD, format!("Не удалось прочитать профиль клавиш: {e}")),
        };
        Self {
            bindings,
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
    }

    fn set_keys(&mut self, keys: [Key; 4]) {
        self.capture = None;
        self.held = [false; 4];
        match save_profile(keys) {
            Ok(()) => {
                self.bindings = keys;
                self.notice.clear();
            }
            Err(e) => self.notice = format!("Не удалось сохранить раскладку: {e}"),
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
                    .bindings
                    .iter()
                    .enumerate()
                    .any(|(j, &other)| i != j && key == other)
                {
                    self.notice = "Клавиша уже назначена другому направлению.".into();
                } else {
                    let mut keys = self.bindings;
                    keys[i] = key;
                    self.set_keys(keys);
                }
            }
        } else if let Some(index) = self.bindings.iter().position(|&b| b == key) {
            self.held[index] = pressed;
        }
    }

    fn key_editor(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (i, label) in DIRECTIONS.iter().enumerate() {
                let binding = if self.capture == Some(i) {
                    "…"
                } else {
                    self.bindings[i].symbol_or_name()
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
            if ui.selectable_label(self.bindings == WASD, "WASD").clicked() {
                self.set_keys(WASD);
            }
            if ui
                .selectable_label(self.bindings == ARROWS, "Стрелки")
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
        let stick = stick_vector(vec2(
            pad.value(Axis::LeftStickX),
            -pad.value(Axis::LeftStickY),
        ));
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
            painter.circle_stroke(pos, 6.0, (1.5, Color32::LIGHT_GRAY));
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
        assert_eq!(parse_profile("Up Left Down Right\n"), Some(ARROWS));
        assert_eq!(
            parse_profile("I J K L"),
            Some([Key::I, Key::J, Key::K, Key::L])
        );
        for invalid in ["W A S A", "W A S", "W A S D X", "F11 A S D"] {
            assert_eq!(parse_profile(invalid), None);
        }
    }

    #[test]
    fn focus_loss_releases_keys_and_cancels_pending_rebind() {
        let mut controls = Controls {
            bindings: WASD,
            ..Controls::default()
        };
        controls.on_key(Key::W, true);
        assert_eq!(keyboard_vector(controls.held), vec2(0.0, -1.0));
        controls.capture = Some(0);
        controls.on_key(Key::A, true);
        assert_eq!(controls.bindings, WASD);
        assert!(!controls.notice.is_empty());
        controls.deactivate();
        assert_eq!(keyboard_vector(controls.held), Vec2::ZERO);
        assert_eq!(controls.capture, None);
    }

    #[test]
    fn motion_is_bounded_and_opposite_keys_cancel() {
        assert_eq!(keyboard_vector([true; 4]), Vec2::ZERO);
        let diagonal = keyboard_vector([true, true, false, false]);
        assert!(diagonal.x < 0.0 && diagonal.y < 0.0 && (diagonal.length() - 1.0).abs() < 1e-6);
        assert_eq!(stick_vector(vec2(DEAD_ZONE, 0.0)), Vec2::ZERO);
        assert_eq!(stick_vector(vec2(f32::NAN, 1.0)), Vec2::ZERO);
        assert!((stick_vector(vec2(0.575, 0.0)).x - 0.5).abs() < 1e-6);
        assert!((stick_vector(vec2(1.0, -1.0)).length() - 1.0).abs() < 1e-6);
    }
}
