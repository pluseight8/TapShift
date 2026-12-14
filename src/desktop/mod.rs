//! GTK is only initialized for the desktop application. The same executable
//! can stage the Android layer, run its display connection, or serve the CLI.
mod editor;

use crate::{Destination, linux};
use adw::prelude::*;
use anyhow::{Result, ensure};
use gtk::{Align, Orientation, glib};
use std::{cell::Cell, rc::Rc, sync::mpsc, thread, time::Duration};

const ID: &str = "io.github.pluseight8.TapShift";

pub fn run(source: linux::Source) -> Result<()> {
    let app = adw::Application::builder().application_id(ID).build();
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            build(app, source.clone());
        }
    });
    let result = app.run_with_args(&["tapshift"]);
    ensure!(
        result == glib::ExitCode::SUCCESS,
        "Не удалось открыть окно TapShift."
    );
    Ok(())
}

pub(super) fn button(title: &str, icon: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder()
        .icon_name(icon)
        .label(title)
        .build();
    gtk::Button::builder().child(&content).build()
}

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .max_width_chars(47)
        .build()
}

fn page(section: Destination, open: &gtk::Button) -> gtk::Box {
    let (title, details, icon, style, hint) = match section {
        Destination::Play => (
            "Google Play",
            "Откройте страницу Brawl Stars, чтобы установить или обновить игру.",
            "system-software-install-symbolic",
            "store",
            "Для проверки используйте тестовый аккаунт.",
        ),
        Destination::Game => (
            "Brawl Stars",
            "Для запуска нужна оригинальная игра, установленная через Google Play.",
            "input-gaming-symbolic",
            "game",
            "Управление включается по F8 или Start. Полный экран по F11.",
        ),
    };
    let body = gtk::Box::new(Orientation::Vertical, 0);
    body.set_valign(Align::Center);
    body.set_halign(Align::Center);
    body.set_margin_start(24);
    body.set_margin_end(24);
    let symbol = gtk::Image::from_icon_name(icon);
    symbol.set_halign(Align::Center);
    symbol.set_pixel_size(42);
    symbol.add_css_class("symbol");
    symbol.add_css_class(style);
    body.append(&symbol);
    let heading = label(title);
    heading.add_css_class("title-1");
    heading.set_margin_top(18);
    body.append(&heading);
    let description = label(details);
    description.add_css_class("dim-label");
    description.set_margin_top(8);
    body.append(&description);
    open.add_css_class("suggested-action");
    open.add_css_class("pill");
    open.set_margin_top(24);
    open.set_halign(Align::Center);
    body.append(open);
    let help = label(hint);
    help.set_margin_top(13);
    help.add_css_class("caption");
    help.add_css_class("dim-label");
    body.append(&help);
    body
}

#[derive(Clone, Copy)]
enum Job {
    Inspect,
    CheckGame,
    Open(Destination),
    Install,
    Rollback,
    Stop,
}

enum Message {
    Progress(&'static str),
    Result(Result<&'static str>, bool, Option<bool>),
}

struct Controls {
    source: linux::Source,
    busy: Cell<bool>,
    returning_from_store: Cell<bool>,
    buttons: [gtk::Button; 2],
    store_link: gtk::Button,
    game_link: gtk::Button,
    refresh: gtk::Button,
    manage: gtk::Button,
    stop: gtk::Button,
    spinner: gtk::Spinner,
    indicator: gtk::Image,
    detail: gtk::Label,
}

impl Controls {
    fn working(&self, busy: bool) {
        self.busy.set(busy);
        for button in &self.buttons {
            button.set_sensitive(!busy);
        }
        self.store_link.set_sensitive(!busy);
        self.game_link.set_sensitive(!busy);
        self.manage.set_sensitive(!busy);
        self.refresh.set_sensitive(!busy);
        self.stop.set_sensitive(!busy);
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
        self.indicator.set_visible(!busy);
    }

    fn result(&self, outcome: Result<&'static str>, game: Option<bool>) {
        self.working(false);
        self.game_link.set_visible(game == Some(true));
        self.store_link.set_visible(
            game == Some(false)
                || outcome
                    .as_ref()
                    .is_err_and(|e| e.is::<linux::GameMissing>()),
        );
        self.indicator.remove_css_class("warning");
        match outcome {
            Ok(text) => {
                self.indicator
                    .set_icon_name(Some("dialog-information-symbolic"));
                self.detail.set_label(text);
            }
            Err(error) => {
                self.indicator.add_css_class("warning");
                self.indicator
                    .set_icon_name(Some("dialog-warning-symbolic"));
                self.detail.set_label(&error.to_string());
            }
        }
    }

    fn submit(self: &Rc<Self>, request: Job) {
        if matches!(request, Job::Open(_)) && linux::install::can_prepare(&self.source) {
            self.offer_setup(request);
            return;
        }
        self.start(request, linux::Start::OfferControls);
    }

    fn offer_setup(self: &Rc<Self>, request: Job) {
        let Some(window) = self.detail.root().and_downcast::<adw::ApplicationWindow>() else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some("Подключить Waydroid к TapShift?"),
            Some(
                "TapShift проверит установленные образы Android и создаст отдельный профиль с ARM64. Система запросит права администратора.\n\nШтатная служба Waydroid будет зарезервирована для TapShift на всём компьютере до снятия привязки. Данные прежнего профиля сохранятся. Для магазина нужен установленный образ с Google Play.",
            ),
        );
        dialog.add_response("cancel", "Отмена");
        dialog.add_response("setup", "Подключить");
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("setup"), move |_, _| {
            if let Some(gui) = weak.upgrade() {
                gui.start(request, linux::Start::SetUp);
            }
        });
        dialog.present(Some(&window));
    }

    fn offer_restart(self: &Rc<Self>, request: Job, previous: linux::Previous) {
        let Some(window) = self.detail.root().and_downcast::<adw::ApplicationWindow>() else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some("Подключить управление TapShift?"),
            Some(
                "В текущем сеансе Android нет связи со службой ввода. Перезапуск подключит клавиатуру, мышь и геймпад. Если в Google Play идёт загрузка, дождитесь её окончания или продолжите без перезапуска.",
            ),
        );
        dialog.add_response("cancel", "Отмена");
        dialog.add_response("keep", "Продолжить без перезапуска");
        dialog.add_response("restart", "Перезапустить Android");
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, reply| {
            let Some(gui) = weak.upgrade() else { return };
            match reply {
                "keep" => gui.start(request, linux::Start::Keep),
                "restart" => gui.start(request, linux::Start::Restart(previous.clone())),
                _ => (),
            }
        });
        dialog.present(Some(&window));
    }

    fn start(self: &Rc<Self>, request: Job, choice: linux::Start) {
        if self.busy.get() {
            return;
        }
        self.working(true);
        self.detail.set_label(match request {
            Job::Stop => "Останавливаю Android…",
            Job::Install => "Добавляю TapShift в меню приложений…",
            Job::Rollback => "Восстанавливаю предыдущий ярлык…",
            _ => "Проверяю состояние Android…",
        });
        let (sender, receiver) = mpsc::channel();
        let source = self.source.clone();
        let launch = thread::Builder::new()
            .name("android".into())
            .spawn(move || {
                let mut game = None;
                let (result, running) = match request {
                    Job::Inspect | Job::CheckGame => {
                        match linux::inspect(&source, matches!(request, Job::CheckGame)) {
                            Ok((state, found)) => {
                                game = found;
                                (Ok(state.message), state.running)
                            }
                            Err(error) => (Err(error), false),
                        }
                    }
                    Job::Open(destination) => {
                        let outcome = linux::open(&source, destination, choice, |message| {
                            let _ = sender.send(Message::Progress(message));
                        });
                        let running =
                            outcome.is_ok() || linux::status(&source).is_ok_and(|s| s.running);
                        (outcome, running)
                    }
                    Job::Install | Job::Rollback => {
                        let outcome = match request {
                            Job::Install => linux::install::install(&source, false),
                            _ => linux::install::rollback(),
                        };
                        let running = linux::status(&source).is_ok_and(|s| s.running);
                        (outcome, running)
                    }
                    Job::Stop => {
                        let outcome = linux::stop(&source);
                        let running =
                            outcome.is_err() && linux::status(&source).is_ok_and(|s| s.running);
                        (outcome, running)
                    }
                };
                let _ = sender.send(Message::Result(result, running, game));
            });
        if let Err(e) = launch {
            self.result(Err(e.into()), None);
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            let Some(gui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            loop {
                match receiver.try_recv() {
                    Ok(Message::Progress(text)) => gui.detail.set_label(text),
                    Ok(Message::Result(result, running, game)) => {
                        if result.is_ok() && matches!(request, Job::Install | Job::Rollback) {
                            gui.manage.set_visible(false);
                        }
                        if let Job::Open(target) = request {
                            gui.returning_from_store
                                .set(result.is_ok() && target == Destination::Play);
                        }
                        if !running || game == Some(true) {
                            gui.returning_from_store.set(false);
                        }
                        gui.stop.set_visible(running);
                        if let Err(error) = &result
                            && let Some(previous) = error.downcast_ref::<linux::Previous>()
                        {
                            gui.offer_restart(request, previous.clone());
                        }
                        gui.result(result, game);
                        return glib::ControlFlow::Break;
                    }
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        gui.result(Err(anyhow::anyhow!("Проверка Android прервана.")), None);
                        return glib::ControlFlow::Break;
                    }
                }
            }
        });
    }
}

fn build(app: &adw::Application, source: linux::Source) {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("TapShift")
        .default_width(588)
        .default_height(492)
        .icon_name(ID)
        .build();
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &gtk::prelude::WidgetExt::display(&window),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let toolbar = adw::ToolbarView::new();
    window.set_content(Some(&toolbar));
    let bar = adw::HeaderBar::new();
    toolbar.add_top_bar(&bar);
    let icon = gtk::Image::new();
    let data = glib::Bytes::from_static(include_bytes!(
        "../../packaging/linux/io.github.pluseight8.TapShift.png"
    ));
    if let Ok(png) = gtk::gdk::Texture::from_bytes(&data) {
        icon.set_paintable(Some(&png));
        icon.set_pixel_size(26);
        icon.set_margin_start(6);
        icon.set_tooltip_text(Some("TapShift · Same game. New platform."));
        bar.pack_start(&icon);
    }
    let settings = gtk::Button::from_icon_name("preferences-system-symbolic");
    settings.set_tooltip_text(Some("Управление"));
    let parent = window.downgrade();
    settings.connect_clicked(move |_| {
        if let Some(window) = parent.upgrade() {
            editor::show(&window);
        }
    });
    bar.pack_end(&settings);
    let portable = linux::install::portable();
    let manage = if portable {
        gtk::Button::from_icon_name("folder-download-symbolic")
    } else {
        gtk::Button::from_icon_name("edit-undo-symbolic")
    };
    manage.set_tooltip_text(Some(if portable {
        "Добавить TapShift в меню приложений"
    } else {
        "Отменить установку в меню приложений"
    }));
    if portable || linux::install::installed() {
        bar.pack_start(&manage);
    }
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::SlideLeftRight)
        .transition_duration(170)
        .vexpand(true)
        .build();
    let tabs = gtk::StackSwitcher::builder().stack(&stack).build();
    bar.set_title_widget(Some(&tabs));
    let play = button("Открыть Google Play", "go-next-symbolic");
    let game = button("Запустить игру", "media-playback-start-symbolic");
    let play_page = page(Destination::Play, &play);
    let game_page = page(Destination::Game, &game);
    let link = |page: &gtk::Box, label: &str| {
        let button = gtk::Button::with_label(label);
        button.add_css_class("flat");
        button.set_halign(Align::Center);
        button.set_margin_top(6);
        button.set_visible(false);
        page.append(&button);
        button
    };
    let store_link = link(&game_page, "Проверить в Google Play");
    let game_link = link(&play_page, "Запустить Brawl Stars");
    stack.add_titled(&play_page, Some("play"), "Google Play");
    stack.add_titled(&game_page, Some("game"), "Brawl Stars");
    let content = gtk::Box::new(Orientation::Vertical, 0);
    stack.set_margin_top(20);
    stack.set_margin_bottom(20);
    content.append(&stack);
    let footer = gtk::Box::builder()
        .orientation(Orientation::Horizontal)
        .spacing(12)
        .margin_top(4)
        .margin_bottom(18)
        .margin_start(20)
        .margin_end(20)
        .build();
    footer.add_css_class("card");
    footer.add_css_class("notice");
    let spinner = gtk::Spinner::new();
    let indicator = gtk::Image::new();
    indicator.set_pixel_size(20);
    let detail = gtk::Label::builder()
        .wrap(true)
        .xalign(0.)
        .hexpand(true)
        .lines(-1)
        .build();
    let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh.set_tooltip_text(Some("Обновить состояние Android"));
    refresh.add_css_class("flat");
    refresh.set_valign(Align::Center);
    footer.append(&indicator);
    footer.append(&spinner);
    footer.append(&detail);
    let stop = gtk::Button::from_icon_name("media-playback-stop-symbolic");
    stop.set_tooltip_text(Some("Остановить Android"));
    stop.add_css_class("flat");
    stop.set_valign(Align::Center);
    stop.set_visible(false);
    footer.append(&stop);
    footer.append(&refresh);
    content.append(&footer);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(372)
        .min_content_height(300)
        .child(&content)
        .build();
    toolbar.set_content(Some(&scroll));

    let panel = Rc::new(Controls {
        source,
        busy: Cell::new(false),
        returning_from_store: Cell::new(false),
        buttons: [play, game],
        store_link,
        game_link,
        spinner,
        indicator,
        detail,
        refresh,
        manage,
        stop,
    });
    let parent = window.downgrade();
    let weak = Rc::downgrade(&panel);
    panel.manage.connect_clicked(move |_| {
        let Some(window) = parent.upgrade() else { return };
        let (title, description, accept, job) = if portable {
            ("Добавить TapShift в меню?", "Приложение и служба управления будут сохранены в вашей домашней папке. Текущий сеанс Android продолжит работу.", "Добавить", Job::Install)
        } else {
            ("Вернуть прежний ярлык?", "TapShift восстановит предыдущий ярлык или уберёт новый при первой установке. Данные Android и управление сохранятся. Изменения вступят в силу при следующем запуске.", "Вернуть", Job::Rollback)
        };
        let alert = adw::AlertDialog::new(Some(title),Some(description));
        alert.add_response("cancel", "Отмена");
        alert.add_response("accept", accept);
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        let state = weak.clone();
        alert.connect_response(Some("accept"), move |_, _| {
            if let Some(gui) = state.upgrade() {
                gui.submit(job);
            }
        });
        alert.present(Some(&window));
    });
    for (button, destination) in panel
        .buttons
        .iter()
        .zip([Destination::Play, Destination::Game])
    {
        let weak = Rc::downgrade(&panel);
        button.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.submit(Job::Open(destination));
            }
        });
    }
    for (link, name, target) in [
        (&panel.store_link, "play", Destination::Play),
        (&panel.game_link, "game", Destination::Game),
    ] {
        let weak = Rc::downgrade(&panel);
        let tabs = stack.downgrade();
        link.connect_clicked(move |_| {
            if let Some(tabs) = tabs.upgrade() {
                tabs.set_visible_child_name(name);
            }
            if let Some(panel) = weak.upgrade() {
                panel.submit(Job::Open(target));
            }
        });
    }
    let weak = Rc::downgrade(&panel);
    panel.refresh.connect_clicked(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.submit(Job::CheckGame);
        }
    });
    let weak = Rc::downgrade(&panel);
    window.connect_is_active_notify(move |window| {
        if window.is_active()
            && let Some(panel) = weak.upgrade()
            && panel.returning_from_store.get()
        {
            panel.submit(Job::CheckGame);
        }
    });
    let weak = Rc::downgrade(&panel);
    let parent = window.downgrade();
    panel.stop.connect_clicked(move |_| {
        let Some(window) = parent.upgrade() else { return };
        let alert = adw::AlertDialog::new(
            Some("Остановить Android?"),
            Some("Приложения в профиле TapShift закроются. Установка или обновление могут прерваться."),
        );
        alert.add_response("cancel", "Отмена");
        alert.add_response("stop", "Остановить");
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        alert.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
        let state = weak.clone();
        alert.connect_response(Some("stop"), move |_, _| {
            if let Some(gui) = state.upgrade() {
                gui.submit(Job::Stop);
            }
        });
        alert.present(Some(&window));
    });
    // The window owns the callbacks. Buttons hold weak references to avoid
    // retaining an entire closed window during a long cold start.
    let controls = panel.clone();
    window.connect_map(move |_| controls.submit(Job::Inspect));
    window.present();
}
