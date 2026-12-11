# Архитектура

Отдельное [сравнение Android-сред](runtime-architecture.md) объясняет выбор Waydroid/Venus для испытаний Linux, Google Play Игры для ПК и подключения телефона по USB.

## Linux

Игру исполняет Android в контейнере Waydroid. Гость использует ядро Linux хоста и выводит окно через Wayland. Это устраняет необходимость запускать ещё одно ядро или кодировать видеопоток для локального экрана. В контейнере всё равно работают Android Framework, ART, SurfaceFlinger и системные службы. Экономию памяти и задержки для Brawl Stars ещё предстоит измерить. [Устройство Waydroid](https://docs.waydro.id/) · [Оконная интеграция](https://docs.waydro.id/usage/waydroid-prop-options)

Два независимых пути отрисовки важны для интерпретации результатов. Интерфейс TapShift и локальное поле управления рисует `eframe` через `wgpu`. В Linux-сборке включён Vulkan. Окно Android-приложения рисуют Waydroid и гостевой драйвер. Название GPU в нижней части окна относится к интерфейсу TapShift. Для игры отдельно нужны совместимые native-библиотеки нужной ABI и работающий гостевой драйвер. Установка ARM-only приложения на хост x86-64 требует отдельного решения по трансляции и лицензированию. [Документация Waydroid о приложениях и архитектурах](https://docs.waydro.id/usage/install-and-run-android-applications)

TapShift обращается к штатному менеджеру сессий и приложений Waydroid от имени текущего пользователя. Проверка состояния пассивна. По запросу открытия магазина или игры адаптер запускает либо пробуждает готовую сессию, ждёт `sys.boot_completed` и проверяет доступность пакета. Один дедлайн ограничивает подготовку и запрос запуска. Блокировка в пользовательском runtime-каталоге упорядочивает одновременно поступившие запросы с окна и из командной строки.

При авторизованном локальном ADB TapShift передаёт ссылку на Brawl Stars прямо в `com.android.vending` активного Android-профиля. При недоступной карточке открывает главный экран Google Play в том же профиле. Сессия без ADB открывает пакет магазина штатной командой Waydroid `app launch com.android.vending`. Доступность игры, установку и обновления определяет сам магазин. [Код менеджера приложений Waydroid](https://github.com/waydroid/waydroid/blob/1.6.3/tools/actions/app_manager.py)

TapShift проверяет источник установки `com.supercell.brawlstars` и запрашивает у Package Manager компонент запуска для того же Android-профиля. Запрос запуска указывает номер профиля и этот компонент. При смене профиля TapShift прекращает операцию. Для связи используется уже авторизованный локальный ADB. Если источник недоступен, кнопку **Играть** предоставляет Google Play.

## Windows

TapShift проверяет опубликованный Google ключ реестра `HKLM\SOFTWARE\Google\Play Games Services` и регистрацию обработчика `googleplaygames` в Windows. Если обе проверки прошли, раздел Google Play передаёт `googleplaygames://deeplink/details` с точным пакетом игры. При отсутствии служб или обработчика открывается официальная страница установки. Доступность карточки и установки для текущего ПК показывает клиент Google. [FAQ Google Play Games](https://developer.android.com/games/playgames/native-pc/faq#initialization) · [Привязки Windows](https://learn.microsoft.com/windows/win32/api/shlwapi/nf-shlwapi-assocquerystringw)

Клиент Google умеет создавать ярлыки игр на рабочем столе и в меню «Пуск». TapShift проверяет известные Windows каталоги пользователя и общие каталоги, читает поддерживаемые `.lnk` и `.url` и извлекает ссылку `googleplaygames://launch/` для точного пакета игры. ShellExecute получает только проверенный адрес. Поиск повторяется перед запуском. Найденный ярлык может устареть, а принятый системой запрос не подтверждает появление игры на экране. [История версий Google Play Games](https://support.google.com/googleplay/answer/13585779?hl=en) · [Microsoft Shell Links](https://learn.microsoft.com/en-us/windows/win32/shell/links)

Google приводит пример URI запуска в документации Play for Native PC. Форматы ярлыков Android-игр могут отличаться между версиями клиента. На корневом уровне рабочего стола и меню «Пуск» проверяется имя Brawl Stars, в подкаталоге `Google Play Games` — адреса ярлыков. Переименованный ярлык на рабочем столе или новая форма адреса могут остаться нераспознанными. Публичная Android-карточка и наличие клиента Google не устанавливают доступность Brawl Stars для данного Windows-ПК. [Документация URI Google](https://developer.android.com/games/playgames/native-pc/faq) · [Совместимость игр с Windows](https://support.google.com/googleplay/answer/15809091?hl=en)

## Google Play

Для распространения GMS требуется отдельная лицензия Google. Совместимость с AOSP/CTS сама по себе не даёт прав на Play Store. Поставка TapShift состоит из настольного приложения. Автоматической поставки совместимого потребительского образа Android с GMS в этой версии нет. TapShift не поставляет GApps, не регистрирует идентификаторы устройств и не меняет результаты проверок Play Integrity. [Google Mobile Services](https://www.android.com/gms/) · [Android Compatibility FAQ](https://source.android.com/docs/compatibility/compatibility-faq)

Общая для обеих ОС интеграция открывает официальную HTTPS-карточку через системный обработчик ссылок. Сеанс Google, пароль и список доступных устройств остаются в браузере или официальном магазине. [Документация ссылок Google Play](https://developer.android.com/distribute/marketing-tools/linking-to-google-play)

## Рассмотренные варианты

| Технология | Что она даёт | Ограничение для TapShift |
| --- | --- | --- |
| Waydroid | Контейнер, отдельное окно приложения, прямой доступ к поддерживаемому оборудованию | Linux, требования к ядру и Wayland, отдельные вопросы GMS и ABI. [Waydroid](https://docs.waydro.id/) |
| AOSP Cuttlefish | Воспроизводимая виртуальная машина для разработки Android, gfxstream с GLES/Vulkan или программный SwiftShader | Полноценный виртуальный гость, отдельная настройка ускорения и лицензирование магазина. [Cuttlefish GPU](https://source.android.com/docs/devices/cuttlefish/gpu) |
| Android Emulator / AVD | Разработческий стенд с KVM либо WHPX и профилями устройств | SDK имеет отдельные условия, а Play-профиль виртуального устройства не даёт лицензию на потребительский дистрибутив. [Ускорение](https://developer.android.com/studio/run/emulator-acceleration) · [Условия SDK](https://developer.android.com/studio/terms) |
| scrcpy | Вывод с уже работающего устройства и передача физического ввода | Нужен Android, транспорт и декодирование видеопотока. Вариант не решает задачу самостоятельного запуска на ПК. [scrcpy](https://github.com/Genymobile/scrcpy) |
| Google Play Games на ПК | Официальный клиент, установка, обновления, управление и параметры кадров для поддерживаемых игр | Windows, доступность зависит от каталога и устройства. [Google Play Games](https://support.google.com/googleplay/answer/11358888?hl=en) |

## Модули и управление

- [game.rs](../src/game.rs) хранит имя игры и идентификатор пакета. Карточка магазина строится из этого идентификатора.
- [desktop.rs](../src/desktop.rs) переводит состояние платформы в доступные действия. [app.rs](../src/app.rs) учитывает завершение фоновых запросов и показывает результат.
- [runtime.rs](../src/runtime.rs) отвечает за интеграцию Linux и инженерную пробу на системном приложении. [official.rs](../src/official.rs) открывает официальные адреса и работает с Windows Shell.
- [phone.rs](../src/phone.rs) работает с физическим Android. [tools.rs](../src/phone/tools.rs) проверяет и подготавливает scrcpy и ADB в пользовательском каталоге. При установке или входе в Google Play TapShift открывает магазин на самом телефоне. Отдельное окно scrcpy выводит экран после запроса открытия игры.
- [controls.rs](../src/controls.rs) обрабатывает физические клавиши, указатель и события геймпада через `gilrs`. Диагонали нормализуются, левый стик имеет настраиваемую радиальную мёртвую зону и чувствительность.
- [settings.rs](../src/settings.rs) хранит два независимых профиля в `$XDG_CONFIG_HOME/TapShift` (обычно `~/.config/TapShift`) или `%APPDATA%\TapShift`. Файл `controls` хранит раскладку и параметры стика. Файл `appearance` хранит тему, масштаб и настройку краткой анимации вкладок. Запись заменяет файл целиком.

F11 изменяет полноэкранный режим окна TapShift. Синхронизация вывода следует доступному режиму дисплея. Настройки официального Windows-клиента и частоту кадров самой игры задают Google Play Games и игра. Локальная диагностика ввода TapShift работает внутри своего окна. В этой версии нет перевода нажатий этих клавиш в игровые касания.
