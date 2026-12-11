# TapShift

**Same game. New platform.**

TapShift — открытый проект на Rust для запуска мобильных игр на ПК. Первая цель — Brawl Stars на Linux и Windows. **TapShift открывает магазин и отправляет системе запрос на запуск оригинальной игры. В работу клиента, матчей и серверов проект не вмешивается.**

## Установка TapShift

- **Linux x86-64.** Скачайте `TapShift-x86_64.AppImage` и добавьте его в меню приложений через Gear Lever. Этот же интерфейс позволяет обновить и удалить TapShift. [Инструкция для Bazzite, Fedora и Arch](docs/install-linux.md)
- **Windows x64.** Откройте `TapShift-x64-Setup.exe`. Установщик добавит TapShift в меню «Пуск» текущего пользователя. Новую версию можно поставить поверх старой. Удаление доступно через параметры Windows. [Установка и выпуск](docs/release.md)

Пакеты публикуются на странице релизов. Для сборок из ещё не опубликованного коммита используйте артефакты GitHub Actions. [Релизы](https://github.com/pluseight8/TapShift/releases) · [Сборки](https://github.com/pluseight8/TapShift/actions)

## Сценарии запуска

| Раздел | Linux | Windows |
| --- | --- | --- |
| **Google Play** | Для новой среды запускает штатную загрузку Android с Google Apps через Waydroid. В готовой среде направляет ссылку на Brawl Stars в Google Play. | Передаёт ссылку на карточку Brawl Stars в клиент Google или открывает официальную страницу загрузки клиента. Доступность установки показывает каталог Google. |
| **Brawl Stars** | Запускает установленную игру после подтверждения её источника через авторизованный локальный ADB. Если источник недоступен, игру можно открыть из Google Play. | Ищет ярлык Brawl Stars для Google Play Games и передаёт распознанный адрес системному обработчику. |

На Bazzite выберите **Google Play → Установить Android с Google Apps**, если у Waydroid ещё нет образа. По запросу пользователя системная служба Waydroid загружает штатный образ для личного использования. Для готовой среды нажмите **Открыть Google Play**. Если доступна кнопка **Настроить окно Waydroid и открыть Play**, сначала сохраните данные открытых Android-приложений. В GNOME используется компактный оконный профиль Waydroid с размером 1280×800 по умолчанию. Авторизация, установка и обновления игры идут внутри магазина. [Подготовка Bazzite](docs/install-linux.md#google-play-в-нативном-waydroid-на-bazzite) · [Лицензирование Waydroid](https://waydro.id/licensing.html)

**Телефон по USB.** Оба раздела также поддерживают отдельный режим для физического Android. TapShift готовит проверенную версию scrcpy, открывает карточку в Google Play на телефоне и выводит его экран при запуске установленной через Play игры. Ввод остаётся на телефоне. [Подключение и сквозная проверка](docs/play-validation.md)

Работают полноэкранный режим окна по F11, системная, светлая и тёмная темы, настройки масштаба и локальная проверка клавиш, мыши и геймпада. В проверочном поле можно переназначить клавиши и настроить чувствительность и мёртвую зону стика.

**Статус 1.0.** На Bazzite Google Play сообщил о несовместимости Brawl Stars с текущим Waydroid. Штатный образ сообщил только x86 ABI. В отдельной среде Android 13 открытый Teto выполнил ARM64-код на x86-64. Установка игры через Google Play и матч остаются непроверенными. [Диагностика совместимости](docs/pc-google-play.md#отказ-google-play-на-bazzite) · [Критерии выпуска 1.0](docs/release.md)

**ARM64 на Linux x86-64.** `tapshift pc arm64 prepare` готовит отдельный профиль Android 17 с Digitalis, а `tapshift pc arm64 start` запускает его и открывает окно. Нужен Guesthouse. Профиль предназначен для проверки ARM64-приложений без Google Play. Для рабочего Google Play по-прежнему используется Waydroid. [Подготовка, откат и результаты испытаний](docs/arm64-runtime.md)

## Сборка и запуск

Версия Rust 1.100.1 зафиксирована в `rust-toolchain.toml`, версии зависимостей — в `Cargo.lock`.

**Linux.** Нужны компилятор C, `pkg-config`, заголовки Wayland и libudev, графическая сессия и драйвер Vulkan. В Debian/Ubuntu зависимости сборки можно установить командой `sudo apt install build-essential pkg-config libwayland-dev libudev-dev`. Для открытия ссылок нужен `gio` или `xdg-open`.

```sh
cargo build --release --locked
./target/release/tapshift
```

Для Linux-адаптера нужны Wayland, Waydroid, GNU `timeout` и `gdbus` (в Debian/Ubuntu входит в `libglib2.0-bin`). Команда `tapshift pc setup` запускает установку штатного Android-образа с Google Apps через службу Waydroid. `tapshift store` открывает локальный Google Play. `tapshift doctor` показывает версию Android, заявленные ABI и графические свойства. На подготовленной тестовой среде с авторизованным локальным ADB `tapshift pc check-arm64` проверяет выполнение ARM64-кода. [Подготовка Bazzite](docs/install-linux.md#google-play-в-нативном-waydroid-на-bazzite) · [Проверка ARM64](tools/arm64-probe/README.md)

**Windows.** Для обычной сборки используйте Rust для Windows и инструменты C++ из Visual Studio Build Tools. В PowerShell выполните

```powershell
cargo build --release --locked
.\target\release\tapshift.exe
```

Для запуска нужны Google Play Игры для ПК и подходящий ярлык игры. Для проверки установки откройте раздел **Google Play** в TapShift и продолжите в клиенте Google. Некоторые игры видны только при поиске по названию внутри клиента. [Справка Google](https://support.google.com/googleplay/answer/15809091?hl=en)

## Политика честной игры

Единственная цель TapShift — дать пользователям возможность играть в оригинальную игру на других платформах, сохраняя предусмотренный разработчиками игровой опыт.

- TapShift категорически не поддерживает читы и любые формы нечестной игры.
- Проект не модифицирует игровой клиент и игровые механики.
- TapShift не предоставляет автоприцеливание, макросы, ботов и игровую автоматизацию.
- Проект не вмешивается в работу серверов игры.
- TapShift не обходит античит и другие системы защиты.
- Проект не контролирует действия нечестных игроков и не поддерживает сторонние модификации.
- TapShift не гарантирует отсутствие блокировок аккаунтов.
- TapShift не является официальным продуктом Supercell и не связан с компанией.

Условия Supercell прямо упоминают эмуляторы в ограничениях использования. Заявление проекта о честной игре не изменяет эти условия. [Условия Supercell, раздел 1](https://supercell.com/en/terms-of-service/)

Код TapShift распространяется под [лицензией MIT](LICENSE). Шрифт Source Sans 3 распространяется под [SIL Open Font License](assets/fonts/LICENSE.md).
