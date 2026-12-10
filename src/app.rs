use crate::{controls::Controls, desktop, game::BRAWL_STARS, theme::*};
use eframe::egui::{self, Align, Button, Color32, Frame, Layout, Margin, RichText, Stroke, vec2};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Play,
    Game,
}

#[derive(Clone, Copy)]
enum Action {
    OpenWeb,
    OpenStore,
    Inspect,
    LaunchGame,
}

enum Outcome {
    WebOpened,
    StoreOpened,
    Inspected(desktop::Status),
    LaunchRequested,
}

struct App {
    page: Page,
    controls: Option<Controls>,
    controls_open: bool,
    status: Option<desktop::Status>,
    status_error: String,
    pending: Option<(Action, Receiver<Result<Outcome, String>>)>,
    store_notice: String,
    game_notice: String,
    renderer: String,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply(&cc.egui_ctx);
        let renderer = cc
            .wgpu_render_state
            .as_ref()
            .map(|state| {
                let info = state.adapter.get_info();
                format!("{:?} · {}", info.backend, info.name)
            })
            .unwrap_or_default();
        eprintln!("TapShift · {renderer}");
        let mut app = Self {
            page: Page::Play,
            controls: None,
            controls_open: false,
            status: None,
            status_error: String::new(),
            pending: None,
            store_notice: String::new(),
            game_notice: String::new(),
            renderer,
        };
        app.request(Action::Inspect, &cc.egui_ctx);
        app
    }

    fn request(&mut self, action: Action, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some((action, rx));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match action {
                Action::OpenWeb => desktop::open_web().map(|()| Outcome::WebOpened),
                Action::OpenStore => desktop::local_store().map(|()| Outcome::StoreOpened),
                Action::Inspect => desktop::inspect().map(Outcome::Inspected),
                Action::LaunchGame => desktop::launch().map(|()| Outcome::LaunchRequested),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        let Some((action, rx)) = &self.pending else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Действие прервано. Попробуйте ещё раз.".into()),
        };
        match result {
            Ok(Outcome::WebOpened) => {
                self.store_notice = "Ссылка передана системному браузеру.".into()
            }
            Ok(Outcome::StoreOpened) => {
                self.store_notice = "Запрос открытия магазина передан Android.".into()
            }
            Ok(Outcome::Inspected(status)) => {
                self.status = Some(status);
                self.status_error.clear();
            }
            Ok(Outcome::LaunchRequested) => {
                self.game_notice = "Запрос запуска передан игровой среде.".into()
            }
            Err(error) => match action {
                Action::OpenStore | Action::OpenWeb => self.store_notice = error,
                Action::LaunchGame => self.game_notice = error,
                Action::Inspect => {
                    self.status = None;
                    self.status_error = error;
                }
            },
        }
        self.pending = None;
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            wordmark(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
                let label = if full {
                    "Выйти из полного экрана"
                } else {
                    "Полный экран"
                };
                let button = ui.button(label).on_hover_text("F11");
                if button.clicked() || ui.input(|i| i.key_pressed(egui::Key::F11)) {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                }
            });
        });
        ui.label(
            RichText::new("Same game. New platform.")
                .size(15.0)
                .color(MUTED),
        );
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            for (page, label) in [(Page::Play, "Google Play"), (Page::Game, BRAWL_STARS.title)] {
                let selected = self.page == page;
                let color = if selected { MINT } else { MUTED };
                let response = ui.add(
                    Button::new(heading(label, 18.0).color(color))
                        .frame_when_inactive(false)
                        .min_size(vec2(112.0, 38.0)),
                );
                if selected {
                    let r = response.rect;
                    ui.painter().line_segment(
                        [r.left_bottom(), r.right_bottom()],
                        Stroke::new(2.0_f32, MINT),
                    );
                }
                if response.clicked() && !selected {
                    self.page = page;
                    self.hide_controls();
                    self.game_notice.clear();
                    self.store_notice.clear();
                    self.request(Action::Inspect, ui.ctx());
                }
            }
        });
        ui.separator();
    }

    fn store(&mut self, ui: &mut egui::Ui) {
        ui.label(heading("Установка и обновления", 34.0));
        ui.add_space(4.0);
        ui.label("Войдите в Google Play, чтобы увидеть доступные для вашего устройства варианты установки.");
        ui.add_space(16.0);
        panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(BRAWL_STARS.title, 26.0));
            ui.label(RichText::new("Supercell").color(MUTED));
            ui.add_space(12.0);
            let local = self.status.as_ref().is_some_and(|s| s.local_store);
            let busy = self.pending.is_some();
            if local {
                if primary(ui, !busy, "Открыть магазин в Android") {
                    self.request(Action::OpenStore, ui.ctx());
                }
                if ui
                    .add_enabled(!busy, Button::new("Карточка игры в браузере"))
                    .clicked()
                {
                    self.request(Action::OpenWeb, ui.ctx());
                }
            } else if primary(ui, !busy, "Открыть в Google Play") {
                self.request(Action::OpenWeb, ui.ctx());
            }
            if matches!(self.pending, Some((Action::OpenWeb | Action::OpenStore, _))) {
                ui.label("Открываем магазин…");
            } else if !self.store_notice.is_empty() {
                ui.label(&self.store_notice);
            }
        });
        ui.add_space(6.0);
        ui.label(
            RichText::new("Аккаунтом и установкой управляет Google Play.")
                .size(16.0)
                .color(MUTED),
        );
    }

    fn hide_controls(&mut self) {
        self.controls_open = false;
        if let Some(controls) = &mut self.controls {
            controls.deactivate();
        }
    }

    fn game(&mut self, ui: &mut egui::Ui) {
        ui.label(heading("Запуск игры", 34.0));
        ui.add_space(10.0);
        panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(heading(BRAWL_STARS.title, 23.0));
            let busy = self.pending.is_some();
            if matches!(self.pending, Some((Action::Inspect, _))) {
                ui.label("Проверяем доступность игры…");
            } else if let Some(status) = &self.status {
                ui.label(&status.game);
                if let Some(label) = status.launch_label
                    && primary(ui, !busy, label)
                {
                    self.request(Action::LaunchGame, ui.ctx());
                }
            } else if !self.status_error.is_empty() {
                ui.label(&self.status_error);
            }
            if matches!(self.pending, Some((Action::LaunchGame, _))) {
                ui.label("Открываем игру…");
            } else if !self.game_notice.is_empty() {
                ui.label(&self.game_notice);
            }
            if ui
                .add_enabled(!busy, Button::new("Проверить ещё раз"))
                .clicked()
            {
                self.game_notice.clear();
                self.request(Action::Inspect, ui.ctx());
            }
        });
        ui.add_space(12.0);
        let open = self.controls_open;
        let label = if open {
            "Закрыть проверку управления"
        } else {
            "Проверить управление"
        };
        if ui.button(label).clicked() {
            if open {
                self.hide_controls();
            } else {
                self.controls_open = true;
            }
        }
        if self.controls_open {
            let controls = self.controls.get_or_insert_with(Controls::default);
            ui.label(
                RichText::new(
                    "Локальная проверка ввода. Раскладка применяется только в этом окне.",
                )
                .size(16.0)
                .color(MUTED),
            );
            controls.ui(ui);
        }
    }
}

fn panel() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(10)
        .inner_margin(Margin::same(18))
}

fn primary(ui: &mut egui::Ui, enabled: bool, label: &str) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(heading(label, 17.0).color(Color32::from_rgb(25, 45, 28)))
            .fill(MINT)
            .corner_radius(6)
            .min_size(vec2(0.0, 38.0)),
    )
    .clicked()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        egui::TopBottomPanel::bottom("renderer")
            .frame(Frame::new().inner_margin(Margin::symmetric(26, 7)))
            .show(ctx, |ui| {
                ui.label(RichText::new(&self.renderer).size(13.0).color(MUTED));
            });
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(26, 18)),
            )
            .show(ctx, |ui| {
                self.header(ui);
                ui.add_space(12.0);
                egui::ScrollArea::vertical()
                    .id_salt(match self.page {
                        Page::Play => "play",
                        Page::Game => "game",
                    })
                    .show(ui, |ui| match self.page {
                        Page::Play => self.store(ui),
                        Page::Game => self.game(ui),
                    });
            });
    }
}

pub fn run() -> Result<String, String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("TapShift")
            .with_title("TapShift")
            .with_inner_size([740.0, 565.0])
            .with_min_inner_size([470.0, 380.0])
            .with_icon(egui::IconData::default()),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "TapShift",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
    .map(|()| String::new())
    .map_err(|e| format!("Не удалось открыть окно: {e}"))
}
