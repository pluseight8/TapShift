use crate::controls::settings::{BUTTONS, KEYS, MOUSE, Settings};
use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{Align, Orientation, cairo};
use std::{cell::Cell, rc::Rc};

const STICKS: [&str; 5] = [
    "Движение",
    "Первый стик",
    "Второй стик",
    "Кнопка 1",
    "Кнопка 2",
];
const MOTION: [&str; 4] = ["Вверх", "Влево", "Вниз", "Вправо"];
const ACTIONS: [&str; 5] = [
    "Первый стик",
    "Второй стик",
    "Кнопка 1",
    "Кнопка 2",
    "Касание курсором",
];
const MARKS: [&str; 5] = ["M", "I", "II", "1", "2"];

fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(title);
    if !description.is_empty() {
        g.set_description(Some(description));
    }
    page.add(&g);
    g
}

fn spin(title: &str, min: i32, max: i32) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min.into(), max.into(), 1.);
    row.set_title(title);
    row.set_numeric(true);
    row
}

fn combo<T>(parent: &adw::PreferencesGroup, title: &str, choices: &[(T, &str)]) -> adw::ComboRow {
    let labels: Vec<_> = choices.iter().map(|(_, text)| *text).collect();
    let row = adw::ComboRow::new();
    row.set_title(title);
    row.set_model(Some(&gtk::StringList::new(&labels)));
    row.set_enable_search(choices.len() > 20);
    parent.add(&row);
    row
}

fn select<T: PartialEq>(row: &adw::ComboRow, table: &[(T, &str)], value: T) {
    if let Some(i) = table.iter().position(|(t, _)| *t == value) {
        row.set_selected(i as u32);
    }
}

fn selected<T: Copy>(row: &adw::ComboRow, table: &[(T, &str)]) -> Result<T> {
    table
        .get(row.selected() as usize)
        .map(|p| p.0)
        .context("Выберите кнопку для каждого действия.")
}

struct Editor {
    motion: [adw::ComboRow; 4],
    actions: [adw::ComboRow; 5],
    pad: [adw::ComboRow; 4],
    zone: adw::SpinRow,
    gain: adw::SpinRow,
    speed: adw::SpinRow,
    radius: adw::SpinRow,
    points: [[adw::SpinRow; 2]; 5],
}

impl Editor {
    fn new(tabs: &gtk::Stack) -> Rc<Self> {
        let keyboard = adw::PreferencesPage::new();
        let controller = adw::PreferencesPage::new();
        let layout = adw::PreferencesPage::new();
        tabs.add_titled(&keyboard, Some("keys"), "Клавиши и мышь");
        tabs.add_titled(&controller, Some("pad"), "Геймпад");
        tabs.add_titled(&layout, Some("layout"), "Экран");
        let directions = group(
            &keyboard,
            "Движение",
            "F8 включает и выключает раскладку. При переходе в другое окно управление выключается.",
        );
        let move_keys = &KEYS[..KEYS.partition_point(|(code, _)| *code < MOUSE)];
        let motion = std::array::from_fn(|i| combo(&directions, MOTION[i], move_keys));
        let input = group(
            &keyboard,
            "Действия",
            "Удерживайте кнопку стика и ведите мышь от центра окна. Для обычного касания укажите место курсором.",
        );
        let actions = std::array::from_fn(|i| combo(&input, ACTIONS[i], KEYS));

        let bindings = group(
            &controller,
            "Управление",
            "Нажмите Start на выбранном геймпаде. Для движения используйте левый стик или крестовину. Удерживайте кнопку и задавайте направление правым стиком.",
        );
        let pad = std::array::from_fn(|i| combo(&bindings, ACTIONS[i], BUTTONS));
        let scale = group(
            &controller,
            "Стики",
            "Удерживайте LB и ведите указатель левым стиком. Нажмите A для касания. После отпускания LB верните стики в центр.",
        );
        let zone = spin("Мёртвая зона, %", 0, 45);
        let gain = spin("Чувствительность, %", 50, 200);
        let speed = spin("Скорость указателя, %", 25, 300);
        for row in [&zone, &gain, &speed] {
            scale.add(row);
        }

        let visual = group(
            &layout,
            "Области касания",
            "Перетащите точки на схеме или задайте координаты в процентах от ширины и высоты окна.",
        );
        let canvas = gtk::DrawingArea::builder()
            .content_height(192)
            .hexpand(true)
            .build();
        canvas.add_css_class("layout");
        canvas.set_cursor_from_name(Some("grab"));
        visual.add(&canvas);
        let radius = spin("Радиус стиков, %", 3, 25);
        visual.add(&radius);
        let positions = group(&layout, "Центры", "");
        let points = std::array::from_fn(|i| {
            let row = adw::ExpanderRow::new();
            row.set_title(&format!("{}  ·  {}", MARKS[i], STICKS[i]));
            positions.add(&row);
            let xy = [
                spin("По горизонтали, %", 1, 99),
                spin("По вертикали, %", 1, 99),
            ];
            for field in &xy {
                row.add_row(field);
            }
            xy
        });
        let result = Rc::new(Self {
            motion,
            actions,
            pad,
            zone,
            gain,
            speed,
            radius,
            points,
        });
        result.connect_canvas(&canvas);
        result
    }

    fn set(&self, s: &Settings) {
        for (row, key) in self.motion.iter().zip(s.motion) {
            select(row, KEYS, key);
        }
        for (row, key) in self.actions.iter().zip(s.actions) {
            select(row, KEYS, key);
        }
        for (row, button) in self.pad.iter().zip(s.controller) {
            select(row, BUTTONS, button);
        }
        for (row, value) in self.points.iter().flatten().zip(s.centers.iter().flatten()) {
            row.set_value(f64::from(*value));
        }
        self.zone.set_value(s.dead_zone.into());
        self.gain.set_value(s.sensitivity.into());
        self.speed.set_value(s.cursor_speed.into());
        self.radius.set_value(s.radius.into());
    }

    fn save(&self) -> Result<()> {
        let mut s = Settings::default();
        for (row, key) in self.motion.iter().zip(&mut s.motion) {
            *key = selected(row, KEYS)?;
        }
        for (row, key) in self.actions.iter().zip(&mut s.actions) {
            *key = selected(row, KEYS)?;
        }
        for (row, button) in self.pad.iter().zip(&mut s.controller) {
            *button = selected(row, BUTTONS)?;
        }
        for (row, value) in self
            .points
            .iter()
            .flatten()
            .zip(s.centers.iter_mut().flatten())
        {
            *value = row.value().round() as u8;
        }
        s.radius = self.radius.value().round() as u8;
        s.dead_zone = self.zone.value().round() as u8;
        s.sensitivity = self.gain.value().round() as u8;
        s.cursor_speed = self.speed.value().round() as u16;
        s.save()
    }

    fn xy(&self, i: usize, w: f64, h: f64) -> (f64, f64) {
        (
            self.points[i][0].value() * w / 100.,
            self.points[i][1].value() * h / 100.,
        )
    }

    fn paint(&self, ctx: &cairo::Context, w: f64, h: f64) {
        ctx.set_source_rgb(0.09, 0.135, 0.15);
        let _ = ctx.paint();
        ctx.set_line_width(1.);
        ctx.set_source_rgba(0.7, 0.84, 0.83, 0.13);
        for i in 1..10 {
            ctx.move_to(w * i as f64 / 10., 0.);
            ctx.line_to(w * i as f64 / 10., h);
            ctx.move_to(0., h * i as f64 / 10.);
            ctx.line_to(w, h * i as f64 / 10.);
        }
        let _ = ctx.stroke();
        ctx.set_font_size(12.);
        for (i, title) in MARKS.iter().enumerate() {
            let (x, y) = self.xy(i, w, h);
            let size = if i < 3 {
                self.radius.value() * h.min(w) / 100.
            } else {
                13.
            };
            let (r, g, b) = if i == 0 {
                (0.65, 0.95, 0.73)
            } else if i < 3 {
                (0.54, 0.79, 1.)
            } else {
                (1., 0.82, 0.46)
            };
            ctx.new_sub_path();
            ctx.arc(x, y, size, 0., std::f64::consts::TAU);
            ctx.set_source_rgba(r, g, b, 0.19);
            let _ = ctx.fill_preserve();
            ctx.set_source_rgb(r, g, b);
            ctx.set_line_width(1.7);
            let _ = ctx.stroke();
            let text_x = x.clamp(9., (w - 9.).max(9.));
            let text_y = y.clamp(9., (h - 9.).max(9.));
            if let Ok(extent) = ctx.text_extents(title) {
                ctx.move_to(text_x - extent.x_advance() / 2., text_y + 4.);
                let _ = ctx.show_text(title);
            }
        }
    }

    fn connect_canvas(self: &Rc<Self>, canvas: &gtk::DrawingArea) {
        for row in self.points.iter().flatten().chain([&self.radius]) {
            let weak = canvas.downgrade();
            row.connect_value_notify(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.queue_draw();
                }
            });
        }
        let editor = Rc::downgrade(self);
        canvas.set_draw_func(move |_, ctx, w, h| {
            if let Some(editor) = editor.upgrade() {
                editor.paint(ctx, w.into(), h.into());
            }
        });
        let dragging = Rc::new(Cell::new(None));
        let start = dragging.clone();
        let drag = gtk::GestureDrag::new();
        let editor = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            start.set(None);
            let (Some(editor), Some(view)) = (editor.upgrade(), gesture.widget()) else {
                return;
            };
            let (w, h) = (f64::from(view.width()), f64::from(view.height()));
            let near = (0..5)
                .map(|i| {
                    let (cx, cy) = editor.xy(i, w, h);
                    (i, cx, cy, (cx - x).hypot(cy - y))
                })
                .min_by(|a, b| a.3.total_cmp(&b.3));
            if let Some((i, cx, cy, distance)) = near
                && distance <= 28.
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                start.set(Some((i, cx, cy)));
            } else {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let editor = Rc::downgrade(self);
        drag.connect_drag_update(move |gesture, dx, dy| {
            let (Some((i, x, y)), Some(editor), Some(view)) =
                (dragging.get(), editor.upgrade(), gesture.widget())
            else {
                return;
            };
            let margin = if i < 3 { editor.radius.value() } else { 1. };
            for (field, offset, size) in [(0, x + dx, view.width()), (1, y + dy, view.height())] {
                editor.points[i][field].set_value(
                    (100. * offset / f64::from(size.max(1)))
                        .round()
                        .clamp(margin, 100. - margin),
                );
            }
        });
        canvas.add_controller(drag);
    }
}

pub fn show(parent: &adw::ApplicationWindow) {
    let dialog = adw::Dialog::builder()
        .title("Управление")
        .content_width(520)
        .content_height(610)
        .build();
    let overlay = adw::ToastOverlay::new();
    let container = adw::ToolbarView::new();
    dialog.set_child(Some(&overlay));
    overlay.set_child(Some(&container));
    let header = adw::HeaderBar::new();
    let reset = gtk::Button::from_icon_name("view-restore-symbolic");
    reset.set_tooltip_text(Some("Вернуть стандартные настройки"));
    let save = gtk::Button::with_label("Сохранить");
    save.add_css_class("suggested-action");
    header.pack_start(&reset);
    header.pack_end(&save);
    container.add_top_bar(&header);

    let body = gtk::Box::new(Orientation::Vertical, 0);
    let tabs = gtk::Stack::builder()
        .vexpand(true)
        .transition_type(gtk::StackTransitionType::SlideLeftRight)
        .build();
    let switch = gtk::StackSwitcher::builder()
        .stack(&tabs)
        .halign(Align::Center)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    body.append(&switch);
    body.append(&tabs);
    container.set_content(Some(&body));
    let editor = Editor::new(&tabs);
    let settings = Settings::load();
    if settings.is_err() {
        overlay.add_toast(adw::Toast::new(
            "Не удалось прочитать настройки. Показаны стандартные.",
        ));
    }
    editor.set(&settings.unwrap_or_default());
    let original = editor.clone();
    reset.connect_clicked(move |_| original.set(&Settings::default()));
    let window = dialog.downgrade();
    let toasts = overlay.downgrade();
    save.connect_clicked(move |_| {
        if let (Some(dialog), Some(overlay)) = (window.upgrade(), toasts.upgrade()) {
            match editor.save() {
                Ok(()) => {
                    dialog.close();
                }
                Err(error) => {
                    let toast = adw::Toast::new(&error.to_string());
                    toast.set_use_markup(false);
                    overlay.add_toast(toast);
                }
            }
        }
    });
    dialog.present(Some(parent));
}
