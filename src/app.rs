#[cfg(target_os = "linux")]
use crate::runtime::{self, PlayLink, Verification};
use crate::{
    controls::Controls,
    desktop::{self, Store, Target},
    game::BRAWL_STARS,
    phone, settings,
    theme::{self, Appearance, Palette, heading},
};
#[cfg(windows)]
use desktop::WindowsStore;
use eframe::egui::{self, Align, Button, Frame, Layout, Margin, RichText, Stroke, pos2, vec2};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::{
    panic::catch_unwind,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const APP_ID: &str = "io.github.pluseight8.TapShift";
const WAIT_NOTICE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Play,
    Game,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Play => "Google Play",
            Self::Game => BRAWL_STARS.title,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    OpenWeb,
    #[cfg(windows)]
    OpenWindowsStore(WindowsStore),
    OpenStore,
    #[cfg(target_os = "linux")]
    PreparePc,
    #[cfg(target_os = "linux")]
    EnablePlayWindows,
    #[cfg(target_os = "linux")]
    ConnectPlay {
        enable_windows: bool,
    },
    #[cfg(target_os = "linux")]
    CheckGame,
    PreparePhone,
    Inspect,
    LaunchGame,
    #[cfg(target_os = "linux")]
    OpenArm64Touch,
}

impl Action {
    fn run(
        self,
        target: Target,
        #[cfg(target_os = "linux")] cancel: &Verification,
        #[cfg(target_os = "linux")] require_signed: bool,
    ) -> Result<Outcome, String> {
        match self {
            Self::OpenWeb => desktop::open_web().map(|()| Outcome::WebOpened),
            #[cfg(windows)]
            Self::OpenWindowsStore(store) => store.open().map(Outcome::StoreRequested),
            #[cfg(target_os = "linux")]
            Self::OpenStore if target == Target::Phone => {
                target.open_store().map(Outcome::StoreRequested)
            }
            #[cfg(windows)]
            Self::OpenStore => target.open_store().map(Outcome::StoreRequested),
            #[cfg(target_os = "linux")]
            Self::OpenStore | Self::EnablePlayWindows => {
                if let Some(message) =
                    desktop::request_profile_store(self == Self::EnablePlayWindows)?
                {
                    return Ok(Outcome::AndroidRequested(message));
                }
                match runtime::open_store(self == Self::EnablePlayWindows, require_signed)? {
                    runtime::PlayOpen::LauncherOnly if !require_signed => {
                        Ok(Outcome::StoreRequested(
                            "Подпись магазина не проверена. Не вводите данные аккаунта в непроверенном магазине.",
                        ))
                    }
                    opened => desktop::linked_store_message(opened)
                        .map(|message| Outcome::PlayConnected(None, message)),
                }
            }
            #[cfg(target_os = "linux")]
            Self::PreparePc => desktop::prepare_pc().map(Outcome::StoreRequested),
            #[cfg(target_os = "linux")]
            Self::ConnectPlay { enable_windows } => {
                let (link, opened) = runtime::connect_play(enable_windows, cancel)?;
                let message = desktop::linked_store_message(opened)?;
                Ok(Outcome::PlayConnected(link.map(Arc::new), message))
            }
            #[cfg(target_os = "linux")]
            Self::CheckGame => runtime::check_and_launch(cancel).map(|result| match result {
                runtime::GameLaunch::Active => Outcome::LaunchRequested(desktop::launch_message()),
                runtime::GameLaunch::NotListed => Outcome::GameNotListed,
            }),
            Self::PreparePhone => phone::prepare().map(|()| Outcome::PhonePrepared),
            Self::Inspect => target.inspect().map(Outcome::Inspected),
            Self::LaunchGame => target.launch().map(Outcome::LaunchRequested),
            #[cfg(target_os = "linux")]
            Self::OpenArm64Touch => {
                crate::runtime::arm64::open_touch().map(|()| Outcome::Arm64TouchOpened)
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn run_linked(self, link: &PlayLink, cancel: &Verification) -> Result<Outcome, String> {
        // Never fall back to a different transport when this connection fails.
        match self {
            Self::Inspect => link
                .availability()
                .and_then(desktop::linked_status)
                .map(Outcome::Inspected),
            Self::OpenStore => link
                .open_store()
                .and_then(desktop::linked_store_message)
                .map(Outcome::StoreRequested),
            Self::LaunchGame => link
                .launch_game()
                .map(|()| Outcome::LaunchRequested(desktop::launch_message())),
            Self::OpenWeb | Self::OpenArm64Touch => self.run(Target::Desktop, cancel, true),
            _ => Err("Сначала отключите временное подключение ADB.".into()),
        }
    }

    fn opens_store(self) -> bool {
        match self {
            Self::OpenWeb | Self::OpenStore => true,
            #[cfg(windows)]
            Self::OpenWindowsStore(_) => true,
            _ => false,
        }
    }
}

enum Outcome {
    WebOpened,
    StoreRequested(&'static str),
    #[cfg(target_os = "linux")]
    AndroidRequested(&'static str),
    #[cfg(target_os = "linux")]
    PlayConnected(Option<Arc<PlayLink>>, &'static str),
    PhonePrepared,
    Inspected(desktop::Status),
    #[cfg(target_os = "linux")]
    GameNotListed,
    LaunchRequested(&'static str),
    #[cfg(target_os = "linux")]
    Arm64TouchOpened,
}

// A signed result can come from an existing ADB server without a PlayLink.
// Losing that transport must not turn a retry into an unchecked launch.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayVerification {
    Optional,
    Verified,
    Recheck,
}

#[cfg(target_os = "linux")]
impl PlayVerification {
    fn after(self, action: Action, result: &Result<Outcome, String>) -> Self {
        match (action, result) {
            (
                _,
                Ok(
                    Outcome::AndroidRequested(_)
                    | Outcome::Inspected(desktop::Status {
                        store: Store::AndroidChecks(_),
                        ..
                    }),
                ),
            ) => Self::Recheck,
            (_, Ok(Outcome::PlayConnected(..))) => Self::Verified,
            (Action::OpenStore, Ok(Outcome::StoreRequested(_))) if self.required() => {
                Self::Verified
            }
            (
                _,
                Ok(Outcome::Inspected(desktop::Status {
                    store: Store::Open | Store::EnableWindows { signed: true },
                    ..
                })),
            ) => Self::Verified,
            (_, Ok(Outcome::GameNotListed)) => self,
            (Action::ConnectPlay { .. } | Action::CheckGame, _) => Self::Recheck,
            (Action::Inspect, _)
            | (Action::OpenStore | Action::EnablePlayWindows | Action::LaunchGame, Err(_))
                if self == Self::Verified =>
            {
                Self::Recheck
            }
            _ => self,
        }
    }

    fn required(self) -> bool {
        self != Self::Optional
    }
}

struct Pending {
    #[cfg(target_os = "linux")]
    cancel: Arc<Verification>,
    action: Action,
    receiver: Receiver<Result<Outcome, String>>,
    started: Instant,
}

enum Notice {
    Info(&'static str),
    StoreRequest(&'static str),
    Error(String),
}

impl Notice {
    fn show(&self, ui: &mut egui::Ui, colors: &Palette) {
        let (text, color) = match self {
            Self::Info(message) | Self::StoreRequest(message) => (*message, colors.muted),
            Self::Error(error) => (error.as_str(), colors.error),
        };
        ui.label(RichText::new(text).color(color));
    }
}

struct App {
    page: Page,
    target: Target,
    appearance: Appearance,
    appearance_error: Option<String>,
    controls: Option<Controls>,
    controls_open: bool,
    status: Option<desktop::Status>,
    status_error: Option<String>,
    pending: Option<Pending>,
    #[cfg(target_os = "linux")]
    play_link: Option<Arc<PlayLink>>,
    #[cfg(target_os = "linux")]
    play_verification: PlayVerification,
    #[cfg(target_os = "linux")]
    package_watch: Option<runtime::PackageWatch>,
    #[cfg(target_os = "linux")]
    private_waydroid: bool,
    inspect_when_idle: bool,
    mirror_running: bool,
    store_notice: Option<Notice>,
    game_notice: Option<Notice>,
    focused: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (appearance, appearance_error) = Appearance::load();
        theme::apply(&cc.egui_ctx);
        appearance.apply(&cc.egui_ctx);
        if let Some(state) = &cc.wgpu_render_state {
            let info = state.adapter.get_info();
            eprintln!("TapShift · {:?} · {}", info.backend, info.name);
        }
        let target = match settings::read("target").as_deref().map(str::trim) {
            Ok("phone") => Target::Phone,
            _ => Target::Desktop,
        };
        let mut app = Self::initial(target, appearance, appearance_error);
        app.request(Action::Inspect, &cc.egui_ctx);
        app
    }

    fn initial(target: Target, appearance: Appearance, appearance_error: Option<String>) -> Self {
        Self {
            page: Page::Play,
            target,
            appearance,
            appearance_error,
            controls: None,
            controls_open: false,
            status: None,
            status_error: None,
            pending: None,
            #[cfg(target_os = "linux")]
            play_link: None,
            #[cfg(target_os = "linux")]
            play_verification: PlayVerification::Optional,
            #[cfg(target_os = "linux")]
            package_watch: None,
            #[cfg(target_os = "linux")]
            private_waydroid: false,
            inspect_when_idle: false,
            mirror_running: false,
            store_notice: None,
            game_notice: None,
            focused: true,
        }
    }

    fn request(&mut self, action: Action, ctx: &egui::Context) {
        if self.pending.is_some() {
            // The inventory in flight can predate an install, update or removal.
            self.inspect_when_idle |= action == Action::Inspect;
            return;
        }
        match action {
            Action::LaunchGame => self.game_notice = None,
            #[cfg(target_os = "linux")]
            Action::OpenArm64Touch | Action::CheckGame => self.game_notice = None,
            Action::Inspect => self.status_error = None,
            _ => self.store_notice = None,
        }
        let (sender, receiver) = mpsc::channel();
        let wake = ctx.clone();
        let target = self.target;
        #[cfg(target_os = "linux")]
        let link = self.play_link.clone();
        #[cfg(target_os = "linux")]
        let require_signed = self.play_verification.required() || self.private_waydroid;
        #[cfg(target_os = "linux")]
        let cancel = {
            let ctx = ctx.clone();
            Arc::new(Verification::with_prompt(move |_| ctx.request_repaint()))
        };
        #[cfg(target_os = "linux")]
        let canceled = cancel.clone();
        let task = thread::Builder::new()
            .name("tapshift-desktop-action".into())
            .spawn(move || {
                let result = catch_unwind(|| {
                    #[cfg(target_os = "linux")]
                    if let Some(link) = link.as_deref() {
                        return action.run_linked(link, &canceled);
                    }
                    action.run(
                        target,
                        #[cfg(target_os = "linux")]
                        &canceled,
                        #[cfg(target_os = "linux")]
                        require_signed,
                    )
                })
                .unwrap_or_else(|_| Err("Действие прервано. Попробуйте ещё раз.".into()));
                #[cfg(target_os = "linux")]
                drop(link);
                let _ = sender.send(result);
                wake.request_repaint();
            });
        match task {
            Ok(_) => {
                self.pending = Some(Pending {
                    #[cfg(target_os = "linux")]
                    cancel,
                    action,
                    receiver,
                    started: Instant::now(),
                });
                ctx.request_repaint();
            }
            Err(error) => {
                self.complete(action, Err(format!("Не удалось начать действие. {error}")))
            }
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Действие прервано. Попробуйте ещё раз.".into()),
        };
        let action = pending.action;
        #[cfg(target_os = "linux")]
        let result = if pending.cancel.cancelled() {
            // The final ADB response and a click can arrive on the same frame.
            drop(result);
            Err(if pending.cancel.fingerprint().is_some() {
                "Если запрос отладки остался на экране Android, нажмите в нём «Отмена» перед повторной проверкой."
            } else {
                "Разовая проверка отменена."
            }.into())
        } else {
            result
        };
        // Starting or reconfiguring Waydroid can change the inventory.
        let refresh_pc = match action {
            Action::OpenStore => self.target == Target::Desktop,
            #[cfg(target_os = "linux")]
            Action::PreparePc
            | Action::EnablePlayWindows
            | Action::ConnectPlay { .. }
            | Action::CheckGame => true,
            #[cfg(windows)]
            Action::OpenWindowsStore(_) => true,
            _ => false,
        };
        let deferred = std::mem::take(&mut self.inspect_when_idle);
        let refresh = (deferred && !(action == Action::Inspect && result.is_err()))
            || refresh_pc
            || (matches!(action, Action::LaunchGame | Action::OpenStore) && result.is_err())
            || matches!(&result, Ok(Outcome::PhonePrepared));
        self.pending = None;
        self.complete(action, result);
        #[cfg(target_os = "linux")]
        if self.watch_installs()
            && self
                .package_watch
                .as_ref()
                .is_none_or(runtime::PackageWatch::stopped)
        {
            // Arm before the post-Play inspection so a fast install cannot fall
            // between the inventory read and subscription.
            let ctx = ctx.clone();
            self.package_watch =
                runtime::PackageWatch::start(BRAWL_STARS.package, move || ctx.request_repaint());
        }
        if refresh {
            self.request(Action::Inspect, ctx);
        }
    }

    fn complete(&mut self, action: Action, result: Result<Outcome, String>) {
        #[cfg(target_os = "linux")]
        if self.target == Target::Desktop {
            self.private_waydroid = runtime::waydroid_profile::experimental();
            let previous = self.play_verification;
            self.play_verification = previous.after(action, &result);
            if previous == PlayVerification::Verified
                && self.play_verification == PlayVerification::Recheck
            {
                if matches!(self.store_notice, Some(Notice::StoreRequest(_))) {
                    self.store_notice = None;
                }
                if matches!(self.game_notice, Some(Notice::Info(_))) {
                    self.game_notice = None;
                }
            }
        }
        match result {
            Ok(Outcome::WebOpened) => {
                self.store_notice = Some(Notice::Info("Запрос передан системному браузеру."));
            }
            Ok(Outcome::StoreRequested(message)) => {
                self.store_notice = Some(Notice::StoreRequest(message));
            }
            #[cfg(target_os = "linux")]
            Ok(Outcome::AndroidRequested(message)) => {
                self.store_notice = Some(Notice::StoreRequest(message));
            }
            #[cfg(target_os = "linux")]
            Ok(Outcome::PlayConnected(link, message)) => {
                self.play_link = link;
                self.status = None;
                self.game_notice = None;
                self.store_notice = Some(Notice::StoreRequest(message));
            }
            Ok(Outcome::PhonePrepared) => {
                self.status = None;
                self.store_notice = Some(Notice::Info("Инструменты USB готовы."));
            }
            Ok(Outcome::Inspected(status)) => {
                #[cfg(target_os = "linux")]
                let was_installed = self.store_game_action().is_some();
                #[cfg(target_os = "linux")]
                let was_missing = self.target == Target::Desktop
                    && self.status.as_ref().is_some_and(|s| {
                        (s.store == Store::Open && s.launch_label.is_none())
                            || s.store == Store::AndroidChecks(runtime::EntryInventory::GameMissing)
                    });
                self.status = Some(status);
                self.status_error = None;
                #[cfg(target_os = "linux")]
                if self.store_game_action().is_some() {
                    if matches!(self.store_notice, Some(Notice::StoreRequest(_))) {
                        self.store_notice = None;
                    }
                    if was_missing {
                        self.game_notice = None;
                    }
                } else if was_installed && matches!(self.game_notice, Some(Notice::Info(_))) {
                    self.game_notice = None;
                }
            }
            // The refresh after a cold start now supplies the actual install
            // state. No store verification was requested or failed.
            #[cfg(target_os = "linux")]
            Ok(Outcome::GameNotListed) => self.status = None,
            Ok(Outcome::LaunchRequested(message)) => {
                self.mirror_running = self.target == Target::Phone;
                self.game_notice = Some(Notice::Info(message));
            }
            #[cfg(target_os = "linux")]
            Ok(Outcome::Arm64TouchOpened) => {
                self.game_notice = Some(Notice::Info("Запрос на открытие Android 17 передан."));
            }
            Err(error) => match action {
                Action::LaunchGame => self.game_notice = Some(Notice::Error(error)),
                #[cfg(target_os = "linux")]
                Action::CheckGame => {
                    self.game_notice = Some(Notice::Error(error));
                }
                #[cfg(target_os = "linux")]
                Action::OpenArm64Touch => self.game_notice = Some(Notice::Error(error)),
                Action::Inspect => {
                    self.status = None;
                    self.status_error = Some(error);
                    #[cfg(target_os = "linux")]
                    {
                        self.play_link = None;
                    }
                }
                _ => self.store_notice = Some(Notice::Error(error)),
            },
        }
        #[cfg(target_os = "linux")]
        if !self.watch_installs() {
            self.package_watch = None;
        }
    }

    #[cfg(target_os = "linux")]
    fn watch_installs(&self) -> bool {
        self.target == Target::Desktop
            && (self.play_verification == PlayVerification::Verified
                || self
                    .status
                    .as_ref()
                    .is_some_and(|s| matches!(s.store, Store::AndroidChecks(_))))
    }

    fn pending_text(&self, page: Page) -> Option<&'static str> {
        let pending = self.pending.as_ref()?;
        let slow = pending.started.elapsed() >= WAIT_NOTICE;
        match (page, pending.action) {
            (_, Action::PreparePhone) => Some("Загружаем и проверяем инструменты USB…"),
            #[cfg(target_os = "linux")]
            (Page::Play, Action::PreparePc) => Some(if slow {
                "Ждём завершения установки Android или системного подтверждения…"
            } else {
                "Waydroid готовит загрузку Android…"
            }),
            #[cfg(target_os = "linux")]
            (Page::Play, Action::EnablePlayWindows) => {
                Some("Настраиваем окно и перезапускаем Android…")
            }
            #[cfg(target_os = "linux")]
            (_, action @ (Action::ConnectPlay { .. } | Action::CheckGame))
                if !pending.cancel.pending() && !pending.cancel.cancelled() =>
            {
                Some(if action == Action::CheckGame {
                    "Проверяем запуск Brawl Stars…"
                } else {
                    "Проверяем открытие Google Play…"
                })
            }
            #[cfg(target_os = "linux")]
            (_, Action::ConnectPlay { .. } | Action::CheckGame) => None,
            (Page::Play, action) if action.opens_store() => Some(if slow {
                "Ждём ответа магазина…"
            } else {
                "Открываем Google Play…"
            }),
            (Page::Game, Action::LaunchGame) => Some(if slow {
                "Ждём ответа игровой среды…"
            } else {
                "Отправляем запрос запуска…"
            }),
            #[cfg(target_os = "linux")]
            (Page::Game, Action::OpenArm64Touch) => Some("Готовим Android 17 и открываем окно…"),
            (_, Action::Inspect) => Some(if slow {
                "Ждём ответа системы…"
            } else {
                "Проверяем доступность…"
            }),
            _ => Some("Дождитесь завершения текущего действия…"),
        }
    }

    fn switch_page(&mut self, page: Page, ctx: &egui::Context) {
        if self.page != page {
            self.page = page;
            self.hide_controls();
            if page == Page::Game || self.status.is_none() {
                self.request(Action::Inspect, ctx);
            }
            ctx.request_repaint();
        }
    }

    fn appearance_menu(&mut self, ui: &mut egui::Ui, fullscreen: bool, colors: &Palette) {
        let previous = self.appearance;
        ui.menu_button("Оформление", |ui| {
            let viewport = ui.ctx().content_rect();
            ui.set_max_width((viewport.width() - 24.0).clamp(120.0, 263.0));
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height((viewport.height() - 72.0).max(56.0))
                .show(ui, |ui| {
                    ui.label(heading("Цветовая тема", 16.0, colors.ink));
                    for (value, label) in Appearance::THEMES {
                        ui.radio_value(&mut self.appearance.theme, value, label);
                    }
                    ui.separator();
                    ui.label(heading("Масштаб интерфейса", 16.0, colors.ink));
                    ui.horizontal_wrapped(|ui| {
                        for scale in Appearance::SCALES {
                            ui.selectable_value(
                                &mut self.appearance.scale,
                                scale,
                                format!("{scale}%"),
                            );
                        }
                    });
                    ui.checkbox(&mut self.appearance.animate, "Анимация вкладок");
                    ui.separator();
                    if ui
                        .button(if fullscreen {
                            "Выйти из полного экрана"
                        } else {
                            "Полный экран"
                        })
                        .on_hover_text("F11")
                        .clicked()
                    {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                        ui.close();
                    }
                    if let Some(error) = &self.appearance_error {
                        ui.label(RichText::new(error).color(colors.error));
                    }
                });
        });
        if self.appearance != previous {
            self.appearance.apply(ui.ctx());
            self.appearance_error = self
                .appearance
                .save()
                .err()
                .map(|error| format!("Оформление действует до закрытия окна. {error}"));
            ui.ctx().request_repaint();
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        let fullscreen = ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
        if ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::F11,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        }) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if ui.available_width() >= 271.0 {
            ui.horizontal(|ui| {
                theme::wordmark(ui, colors);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.appearance_menu(ui, fullscreen, colors);
                });
            });
        } else {
            ui.horizontal(|ui| theme::wordmark(ui, colors));
            self.appearance_menu(ui, fullscreen, colors);
        }
        ui.label(
            RichText::new("Same game. New platform.")
                .size(14.0)
                .color(colors.muted),
        );
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            let current = self.page;
            for page in [Page::Play, Page::Game] {
                let selected = current == page;
                let ink = if selected { colors.accent } else { colors.ink };
                let response = ui.add(
                    Button::new(heading(page.title(), 17.0, ink))
                        .selected(selected)
                        .frame_when_inactive(false)
                        .corner_radius(6)
                        .min_size(vec2(0.0, 40.0)),
                );
                if response.clicked() {
                    self.switch_page(page, ui.ctx());
                }
                let intensity = if self.appearance.animate {
                    ui.ctx().animate_bool_with_time(
                        response.id.with("tab-selection"),
                        selected,
                        0.12,
                    )
                } else {
                    f32::from(selected)
                };
                if intensity > 0.0 {
                    let r = response.rect.shrink(5.0);
                    ui.painter().line_segment(
                        [pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())],
                        Stroke::new(2.0_f32, colors.accent.gamma_multiply(intensity)),
                    );
                }
            }
        });
        ui.separator();
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (target, label) in [
                    (Target::Desktop, "Среда ПК"),
                    (Target::Phone, "Телефон по USB"),
                ] {
                    if ui.selectable_label(self.target == target, label).clicked()
                        && self.target != target
                    {
                        self.select_target(target, ui.ctx());
                    }
                }
                #[cfg(target_os = "linux")]
                if self.play_link.is_some() && ui.button("Отключить ADB").clicked() {
                    self.play_link = None;
                    self.package_watch = None;
                    self.play_verification = PlayVerification::Recheck;
                    self.status = None;
                    self.game_notice = None;
                    self.store_notice = Some(Notice::Info("Временное подключение ADB закрыто."));
                    self.request(Action::Inspect, ui.ctx());
                }
            });
        });
    }

    fn select_target(&mut self, target: Target, ctx: &egui::Context) {
        #[cfg(target_os = "linux")]
        {
            self.play_link = None;
            self.play_verification = PlayVerification::Optional;
            self.package_watch = None;
        }
        if self.target == Target::Phone {
            phone::close_mirror();
            self.mirror_running = false;
        }
        self.target = target;
        self.status = None;
        self.status_error = None;
        self.store_notice = None;
        self.game_notice = None;
        self.hide_controls();
        let saved = match target {
            Target::Desktop => "desktop\n",
            Target::Phone => "phone\n",
        };
        if let Err(error) = settings::write("target", saved) {
            self.store_notice = Some(Notice::Error(format!(
                "Не удалось сохранить выбор среды. {error}"
            )));
        }
        self.request(Action::Inspect, ctx);
    }

    fn store(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        ui.label(heading("Установка и обновления", 31.0, colors.ink));
        panel(ui, colors, |ui| {
            ui.label(heading(BRAWL_STARS.title, 24.0, colors.ink));
            ui.label(RichText::new("Supercell").color(colors.muted));
            ui.add_space(5.0);
            if self.pending.is_none()
                && let Some(Notice::Error(error)) = &self.store_notice
            {
                ui.label(RichText::new(error).color(colors.error));
            }
            if self.target == Target::Phone {
                self.phone_store_actions(ui, colors);
            } else {
                self.desktop_store_actions(ui, colors);
            }
            if let Some(message) = self.pending_text(Page::Play) {
                Notice::Info(message).show(ui, colors);
            } else if let Some(notice @ (Notice::Info(_) | Notice::StoreRequest(_))) =
                &self.store_notice
            {
                notice.show(ui, colors);
            }
        });
    }

    #[cfg(target_os = "linux")]
    fn connection_pending(&self, ui: &mut egui::Ui) -> bool {
        let Some(task) = &self.pending else {
            return false;
        };
        if !matches!(task.action, Action::ConnectPlay { .. } | Action::CheckGame) {
            return false;
        }
        if task.cancel.cancelled() {
            ui.label("Закрываем подключение…");
        } else if task.cancel.pending() {
            if let Some(fingerprint) = task.cancel.fingerprint() {
                ui.label("Отпечаток ADB для этой проверки");
                ui.add(egui::Label::new(RichText::new(fingerprint).monospace()).wrap());
                ui.label("Разрешите отладку только при совпадении отпечатка. Оставьте «Всегда разрешать» выключенным.");
            } else {
                ui.label("Проверяем установку в Waydroid…");
            }
            if secondary(ui, true, "Отменить проверку") {
                task.cancel.cancel();
            }
        }
        true
    }

    #[cfg(target_os = "linux")]
    fn verified_game(&self) -> Option<&'static str> {
        let status = self.status.as_ref()?;
        if self.target == Target::Desktop
            && self.play_verification == PlayVerification::Verified
            && status.store == Store::Open
        {
            status.launch_label
        } else {
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn store_game_action(&self) -> Option<&'static str> {
        let status = self.status.as_ref()?;
        if self.target == Target::Desktop
            && status.store == Store::AndroidChecks(runtime::EntryInventory::GameListed)
        {
            return status.launch_label;
        }
        self.verified_game()
    }

    #[cfg(target_os = "linux")]
    fn desktop_store_actions(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        let busy = self.pending.is_some();
        let store = self.status.as_ref().map(|status| status.store);
        let installed = self.store_game_action();
        if self.private_waydroid {
            ui.label(desktop::PRIVATE_WARNING);
        }
        if self.connection_pending(ui) {
            return;
        }
        let offer_check = self.play_link.is_none()
            && matches!(
                store,
                Some(Store::CheckOnOpen | Store::EnableWindows { signed: false })
            );
        if self.play_link.is_some() {
            ui.label("Для проверки используется временное подключение ADB. Оно закроется при смене среды или выходе из TapShift.");
        }
        if let Some(error) = &self.status_error {
            ui.label(RichText::new(error).color(colors.error));
        }
        let primary_action = match store {
            Some(Store::PreparePc) => {
                ui.label("Waydroid скачает около 1,4 ГБ с официального канала. Система может запросить подтверждение администратора.");
                Some(("Установить Android с Google Apps", Action::PreparePc))
            }
            Some(
                Store::EnableWindows { .. }
                | Store::AndroidChecks(runtime::EntryInventory::NeedsWindows),
            ) => {
                ui.label("Текущая сессия Android будет перезапущена.");
                Some((
                    "Настроить окно Waydroid и открыть Play",
                    Action::EnablePlayWindows,
                ))
            }
            Some(Store::CheckOnOpen) => Some(("Открыть Google Play", Action::OpenStore)),
            Some(Store::AndroidChecks(_)) => {
                ui.label("Android проверит подпись Google Play перед открытием карточки. Доступность игры определяет магазин.");
                Some(("Открыть Brawl Stars в Google Play", Action::OpenStore))
            }
            Some(Store::Open) => {
                ui.label("Подпись Google Play подтверждена. Сертификацию устройства показывает сам магазин.");
                if installed.is_some()
                    && let Some(status) = &self.status
                {
                    ui.label(&status.game);
                }
                Some(("Открыть Google Play", Action::OpenStore))
            }
            Some(Store::Unavailable) => {
                if let Some(status) = &self.status {
                    ui.label(&status.game);
                }
                None
            }
            _ => None,
        };
        if offer_check {
            ui.label("Для проверки подписей магазина и игры TapShift временно подключит ADB к Waydroid. В Android разрешите отладку один раз, без «Всегда разрешать».");
            if primary(ui, !busy, "Проверить и открыть Play", colors) {
                self.request(
                    Action::ConnectPlay {
                        enable_windows: matches!(store, Some(Store::EnableWindows { .. })),
                    },
                    ui.ctx(),
                );
            }
            if self.play_verification.required() {
                ui.label("Чтобы снова открыть магазин, повторите проверку подписи Google Play.");
            } else if !self.private_waydroid {
                ui.label("Без ADB подпись магазина не проверяется. Не вводите данные аккаунта в непроверенном магазине.");
            }
        }
        let retry = self.status_error.is_some()
            || matches!(store, Some(Store::PreparePc | Store::Unavailable))
            || matches!(&self.store_notice, Some(Notice::Error(_)));
        ui.horizontal_wrapped(|ui| {
            if let Some(label) = installed
                && primary(ui, !busy, label, colors)
            {
                // Launch verifies the store, installer and game again. A page
                // change which requests inventory first would swallow this click.
                self.page = Page::Game;
                self.hide_controls();
                self.request(Action::LaunchGame, ui.ctx());
            }
            if let Some((label, action)) = primary_action
                && !(offer_check && (self.private_waydroid || self.play_verification.required()))
            {
                let clicked = if offer_check || installed.is_some() {
                    secondary(ui, !busy, label)
                } else {
                    primary(ui, !busy, label, colors)
                };
                if clicked {
                    self.request(action, ui.ctx());
                }
            }
            if retry && secondary(ui, !busy, "Проверить ещё раз") {
                self.request(Action::Inspect, ui.ctx());
            }
            if (store.is_some() || self.status_error.is_some())
                && secondary(ui, !busy, "Карточка в браузере")
            {
                self.request(Action::OpenWeb, ui.ctx());
            }
        });
    }

    #[cfg(windows)]
    fn desktop_store_actions(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        let busy = self.pending.is_some();
        let primary_action = match self.status.as_ref().map(|status| status.store) {
            Some(Store::Windows(WindowsStore::Client)) => {
                ui.label("Войдите в аккаунт в клиенте Google Play Игры для ПК. Если карточка не открылась, найдите Brawl Stars по точному названию в клиенте.");
                Some(("Открыть карточку Brawl Stars", WindowsStore::Client))
            }
            Some(Store::Windows(WindowsStore::Download)) => {
                ui.label("Установите или восстановите Google Play Игры для ПК, чтобы проверить доступность Brawl Stars на этом компьютере.");
                Some(("Скачать Google Play Игры для ПК", WindowsStore::Download))
            }
            Some(Store::Unavailable) => {
                ui.label("Не удалось проверить готовность Google Play Игр для ПК.");
                None
            }
            _ => None,
        };
        if let Some((label, store)) = primary_action
            && primary(ui, !busy, label, colors)
        {
            self.request(Action::OpenWindowsStore(store), ui.ctx());
        }
        ui.horizontal_wrapped(|ui| {
            if secondary(ui, !busy, "Карточка для Android в браузере") {
                self.request(Action::OpenWeb, ui.ctx());
            }
            if secondary(ui, !busy, "Проверить клиент") {
                self.request(Action::Inspect, ui.ctx());
            }
        });
    }

    fn phone_store_actions(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        let busy = self.pending.is_some();
        if let Some(error) = &self.status_error {
            ui.label(error);
        }
        if let Some(status) = &self.status {
            if status.store == Store::PreparePhone {
                ui.label("Для трансляции TapShift загрузит официальный пакет scrcpy.");
                if primary(ui, !busy, "Подготовить USB-трансляцию", colors) {
                    self.request(Action::PreparePhone, ui.ctx());
                }
            } else if status.store == Store::Open {
                ui.label(
                    "Войдите в Google Play на телефоне. TapShift выводит экран после запуска игры.",
                );
                if primary(ui, !busy, "Открыть Play на телефоне", colors) {
                    self.request(Action::OpenStore, ui.ctx());
                }
            } else {
                ui.label(&status.game);
            }
        }
        if secondary(ui, !busy, "Проверить подключение") {
            self.request(Action::Inspect, ui.ctx());
        }
    }

    fn hide_controls(&mut self) {
        self.controls_open = false;
        if let Some(controls) = &mut self.controls {
            controls.deactivate();
        }
    }

    fn game(&mut self, ui: &mut egui::Ui, colors: &Palette) {
        ui.label(heading(BRAWL_STARS.title, 31.0, colors.ink));
        panel(ui, colors, |ui| {
            let busy = self.pending.is_some();
            #[cfg(target_os = "linux")]
            if self.target == Target::Desktop && self.private_waydroid {
                ui.label(desktop::PRIVATE_WARNING);
            }
            #[cfg(target_os = "linux")]
            if self.connection_pending(ui) {
                if let Some(message) = self.pending_text(Page::Game) {
                    Notice::Info(message).show(ui, colors);
                }
                return;
            }
            let has_status = self.status.is_some() || self.status_error.is_some();
            let launch = self.status.as_ref().and_then(|status| status.launch_label);
            if let Some(status) = &self.status {
                ui.label(&status.game);
            } else if let Some(error) = &self.status_error {
                ui.label(RichText::new(error).color(colors.error));
            } else if let Some(message) = self.pending_text(Page::Game) {
                Notice::Info(message).show(ui, colors);
            }
            let launch_action = Action::LaunchGame;
            #[cfg(target_os = "linux")]
            let launch_action = if self.play_link.is_none()
                && launch.is_some()
                && self.target == Target::Desktop
                && self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.store == Store::CheckOnOpen)
            {
                ui.label("Если игра найдена, Android может запросить разовую отладку ADB. Оставьте «Всегда разрешать» выключенным.");
                Action::CheckGame
            } else {
                launch_action
            };
            ui.horizontal_wrapped(|ui| {
                let open_local = cfg!(target_os = "linux")
                    && self.target == Target::Desktop
                    && self
                        .status
                        .as_ref()
                        .is_some_and(|status| status.store == Store::Open);
                if let Some(label) = launch {
                    if primary(ui, !busy, label, colors) {
                        self.request(launch_action, ui.ctx());
                    }
                    if open_local && secondary(ui, !busy, "Открыть Google Play") {
                        self.switch_page(Page::Play, ui.ctx());
                        self.request(Action::OpenStore, ui.ctx());
                    }
                } else if !busy {
                    let label = if open_local {
                        "Открыть Google Play"
                    } else {
                        "Перейти в Google Play"
                    };
                    if primary(ui, true, label, colors) {
                        self.switch_page(Page::Play, ui.ctx());
                        if open_local {
                            self.request(Action::OpenStore, ui.ctx());
                        }
                    }
                }
                let retry = self.status_error.is_some()
                    || matches!(self.game_notice, Some(Notice::Error(_)));
                if secondary(
                    ui,
                    !busy,
                    if retry {
                        "Проверить ещё раз"
                    } else {
                        "Обновить статус"
                    },
                ) {
                    self.request(Action::Inspect, ui.ctx());
                }
            });
            if has_status && let Some(message) = self.pending_text(Page::Game) {
                Notice::Info(message).show(ui, colors);
            } else if let Some(notice) = &self.game_notice {
                notice.show(ui, colors);
            }
        });
        if self.target == Target::Phone {
            return;
        }
        ui.add_space(8.0);
        let label = if self.controls_open {
            "Закрыть настройки управления"
        } else {
            "Настроить управление"
        };
        if secondary(ui, true, label) {
            if self.controls_open {
                self.hide_controls();
            } else {
                self.controls_open = true;
            }
        }
        if self.controls_open {
            panel(ui, colors, |ui| {
                #[cfg(windows)]
                ui.label(
                    RichText::new("Раскладка применяется в этом поле проверки.")
                        .color(colors.muted),
                );
                #[cfg(target_os = "linux")]
                let waydroid_controls = self.target == Target::Desktop
                    && self
                        .status
                        .as_ref()
                        .is_some_and(|s| matches!(s.store, Store::AndroidChecks(_)));
                let controls = self.controls.get_or_insert_with(Controls::default);
                #[cfg(target_os = "linux")]
                if waydroid_controls {
                    controls.edit_waydroid(ui);
                }
                controls.ui(ui);
                #[cfg(target_os = "linux")]
                if !waydroid_controls {
                    ui.separator();
                    controls.edit_android_stick(ui);
                    if secondary(
                        ui,
                        self.pending.is_none(),
                        "Открыть Android 17 с сенсорным вводом",
                    ) {
                        self.request(Action::OpenArm64Touch, ui.ctx());
                    }
                }
            });
        }
    }
}

fn panel(ui: &mut egui::Ui, colors: &Palette, show: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(colors.surface)
        .stroke(Stroke::new(1.0_f32, colors.border))
        .corner_radius(14)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            show(ui);
        });
}

fn secondary(ui: &mut egui::Ui, enabled: bool, label: &str) -> bool {
    ui.add_enabled(enabled, Button::new(label).wrap().min_size(vec2(0.0, 40.0)))
        .clicked()
}

fn primary(ui: &mut egui::Ui, enabled: bool, label: &str, colors: &Palette) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(heading(label, 16.0, colors.action_ink))
            .fill(colors.action)
            .corner_radius(6)
            .wrap()
            .min_size(vec2(0.0, 40.0)),
    )
    .clicked()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive(ctx);
        if self.mirror_running {
            if let Some(result) = phone::poll_mirror() {
                self.mirror_running = false;
                self.game_notice = Some(match result {
                    Ok(()) => Notice::Info("Трансляция завершена."),
                    Err(error) => Notice::Error(error),
                });
            } else {
                ctx.request_repaint_after(Duration::from_millis(750));
            }
        }
        let focused = ctx.input(|input| input.focused);
        let refresh_on_focus = self.page == Page::Game || self.target == Target::Desktop;
        #[cfg(target_os = "linux")]
        let changed = focused
            && self
                .package_watch
                .as_ref()
                .is_some_and(runtime::PackageWatch::changed);
        #[cfg(not(target_os = "linux"))]
        let changed = false;
        if changed || (focused && !self.focused && refresh_on_focus) {
            self.request(Action::Inspect, ctx);
        }
        self.focused = focused;
        if let Some(pending) = &self.pending
            && let Some(remaining) = WAIT_NOTICE.checked_sub(pending.started.elapsed())
        {
            ctx.request_repaint_after(remaining);
        }

        let colors = Palette::for_theme(ctx.theme());
        egui::CentralPanel::default()
            .frame(Frame::new().fill(colors.background))
            .show(ctx, |ui| {
                let width = ui.available_width();
                let height = ui.available_height();
                let side_margin = if width < 500.0 { 14.0 } else { 28.0 };
                let gutter = (0.5 * (width - 748.0)).max(side_margin);
                let content = (width - 2.0 * gutter - ui.spacing().item_spacing.x).max(0.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(gutter);
                    ui.allocate_ui_with_layout(
                        vec2(content, height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(content);
                            let keep_header_visible = height >= 320.0;
                            if keep_header_visible {
                                ui.add_space(17.0);
                                self.header(ui, &colors);
                                ui.add_space(13.0);
                            }
                            egui::ScrollArea::vertical()
                                .id_salt(self.page.title())
                                .show(ui, |ui| {
                                    if !keep_header_visible {
                                        ui.add_space(17.0);
                                        self.header(ui, &colors);
                                        ui.add_space(13.0);
                                    }
                                    match self.page {
                                        Page::Play => self.store(ui, &colors),
                                        Page::Game => self.game(ui, &colors),
                                    }
                                    ui.add_space(16.0);
                                });
                        },
                    );
                });
            });
    }
}

impl Drop for App {
    fn drop(&mut self) {
        phone::close_mirror();
    }
}

pub fn run() -> Result<String, String> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../packaging/linux/io.github.pluseight8.TapShift.png"
    ))
    .map_err(|error| format!("Не удалось загрузить значок TapShift. {error}"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title("TapShift")
            .with_inner_size([740.0, 565.0])
            .with_min_inner_size([360.0, 330.0])
            .with_icon(icon),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "TapShift",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
    .map(|()| String::new())
    .map_err(|error| format!("Не удалось открыть окно. {error}"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use PlayVerification::{Optional, Recheck, Verified};

    const CONNECT: Action = Action::ConnectPlay {
        enable_windows: false,
    };

    fn inspect(store: Store) -> Result<Outcome, String> {
        Ok(Outcome::Inspected(desktop::Status {
            store,
            game: String::new(),
            launch_label: None,
        }))
    }

    fn signed_game(game: runtime::GameState) -> Result<Outcome, String> {
        desktop::linked_status(runtime::Availability::Running {
            store: runtime::PlayState::Signed,
            game,
            windows: true,
        })
        .map(Outcome::Inspected)
    }

    #[test]
    fn on_device_install_refresh_never_counts_as_a_signed_result() {
        use runtime::EntryInventory::{GameListed, GameMissing};
        let mut app = App::initial(Target::Desktop, Appearance::default(), None);
        app.complete(Action::Inspect, inspect(Store::AndroidChecks(GameMissing)));
        app.complete(Action::OpenStore, Ok(Outcome::AndroidRequested("sent")));
        assert!(app.play_verification == Recheck && app.watch_installs());
        assert!(app.store_game_action().is_none());
        app.game_notice = Some(Notice::Error("missing".into()));
        app.complete(
            Action::Inspect,
            Ok(Outcome::Inspected(desktop::Status {
                store: Store::AndroidChecks(GameListed),
                game: String::new(),
                launch_label: Some("Проверить и запустить"),
            })),
        );
        assert_eq!(app.store_game_action(), Some("Проверить и запустить"));
        assert!(app.verified_game().is_none() && app.game_notice.is_none());
        assert!(app.store_notice.is_none() && app.pending.is_none());
        app.complete(Action::Inspect, inspect(Store::AndroidChecks(GameMissing)));
        assert!(app.store_game_action().is_none());
        app.complete(Action::Inspect, Err("profile changed".into()));
        assert!(!app.watch_installs());
    }

    #[test]
    fn play_offers_manual_launch_only_while_the_install_is_verified() {
        use runtime::GameState::*;
        let mut app = App::initial(Target::Desktop, Appearance::default(), None);
        app.complete(CONNECT, Ok(Outcome::PlayConnected(None, "sign in")));
        for game in [Missing, OtherInstaller, Unverified, UnknownSigner, Missing] {
            app.complete(Action::Inspect, signed_game(game));
            assert!(app.verified_game().is_none());
        }
        app.game_notice = Some(Notice::Error("missing".into()));
        app.complete(Action::Inspect, signed_game(Play));
        assert_eq!(app.verified_game(), Some("Запустить Brawl Stars"));
        assert!(app.page == Page::Play && app.pending.is_none());
        assert!(app.game_notice.is_none() && app.store_notice.is_none());

        app.complete(Action::LaunchGame, Err("launch failed".into()));
        assert!(app.verified_game().is_none());
        app.complete(Action::Inspect, signed_game(Play));
        assert!(matches!(app.game_notice, Some(Notice::Error(_))));
        app.complete(
            Action::LaunchGame,
            Ok(Outcome::LaunchRequested(desktop::launch_message())),
        );
        app.complete(Action::Inspect, signed_game(Missing));
        assert!(app.verified_game().is_none() && app.game_notice.is_none());
        app.complete(
            Action::Inspect,
            desktop::linked_status(runtime::Availability::Frozen).map(Outcome::Inspected),
        );
        assert!(app.verified_game().is_none());
        app.complete(Action::CheckGame, Err("could not start".into()));
        app.complete(Action::Inspect, signed_game(Play));
        assert!(matches!(app.game_notice, Some(Notice::Error(_))));
    }

    #[test]
    fn a_package_event_during_inventory_is_queued_but_never_reconnects_on_failure() {
        let mut app = App::initial(Target::Desktop, Appearance::default(), None);
        let ctx = egui::Context::default();
        let (sender, receiver) = mpsc::channel();
        app.pending = Some(Pending {
            action: Action::Inspect,
            receiver,
            cancel: Arc::new(Verification::default()),
            started: Instant::now(),
        });
        app.play_verification = Verified;
        app.request(Action::Inspect, &ctx);
        app.request(Action::Inspect, &ctx);
        assert!(app.inspect_when_idle);
        sender.send(Err("disconnected".into())).ok().unwrap();
        app.receive(&ctx);
        assert!(!app.inspect_when_idle && app.pending.is_none());
        assert_eq!(app.play_verification, Recheck);
        assert!(app.package_watch.is_none() && app.verified_game().is_none());
    }

    #[test]
    fn existing_adb_sign_in_cannot_fall_back_to_an_unchecked_retry() {
        let opened = Ok(Outcome::PlayConnected(None, "sign in"));
        let verified = Optional.after(CONNECT, &opened);
        assert_eq!(verified, Verified);
        assert!(verified.required());
        let launcher = inspect(Store::CheckOnOpen);
        for lost in [
            inspect(Store::CheckOnOpen),
            inspect(Store::EnableWindows { signed: false }),
            Err("disconnected".into()),
        ] {
            let retry = verified.after(Action::Inspect, &lost);
            assert_eq!(retry, Recheck);
            assert!(retry.after(Action::Inspect, &launcher).required());
            assert_eq!(retry.after(Action::OpenStore, &opened), Verified);
        }
    }

    #[test]
    fn signed_store_errors_keep_retries_verified_after_refresh() {
        for (store, action) in [
            (Store::Open, Action::OpenStore),
            (
                Store::EnableWindows { signed: true },
                Action::EnablePlayWindows,
            ),
        ] {
            let verified = Optional.after(Action::Inspect, &inspect(store));
            assert!(verified.required());
            let failed = verified.after(action, &Err("disconnected".into()));
            assert_eq!(failed, Recheck);
            let refreshed = failed.after(Action::Inspect, &inspect(Store::CheckOnOpen));
            assert!(refreshed.required());
        }
    }

    #[test]
    fn fresh_launcher_remains_optional_until_verification() {
        let initial = Optional.after(Action::Inspect, &inspect(Store::CheckOnOpen));
        assert!(!initial.required());
        let missing = Ok(Outcome::GameNotListed);
        let launcher = Ok(Outcome::StoreRequested("launcher"));
        assert_eq!(initial.after(Action::CheckGame, &missing), Optional);
        assert_eq!(initial.after(Action::OpenStore, &launcher), Optional);
        for action in [CONNECT, Action::CheckGame] {
            assert!(initial.after(action, &Err("cancelled".into())).required());
        }
        let launched = Ok(Outcome::LaunchRequested(desktop::launch_message()));
        assert!(initial.after(Action::CheckGame, &launched).required());
    }
}
