# Установка TapShift на Linux

## Установка и запуск

1. Скачайте `TapShift-x86_64.AppImage` со страницы релизов. Архив исходников и файл `.zsync` предназначены для сборки и обновлений. [Релизы TapShift](https://github.com/pluseight8/TapShift/releases)
2. Откройте скачанный файл в **Gear Lever** и нажмите **Move to the app menu** («Добавить в меню приложений»). На Bazzite Gear Lever доступен в Bazaar. На Fedora и Arch его можно установить из Flathub через графический менеджер приложений с подключённым Flathub. [Gear Lever на Flathub](https://flathub.org/apps/it.mijorus.gearlever) · [Инструкция Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/AppImage/)
3. Запустите TapShift из меню приложений. Для запуска переносимой копии достаточно разрешить исполнение файла в его свойствах и открыть его в файловом менеджере. [Инструкция AppImage](https://docs.appimage.org/user-guide/run-appimages.html)

Пакет рассчитан на Linux x86-64 с библиотеками udev и системным обработчиком веб-ссылок. Для окна TapShift рекомендуется Vulkan. Если драйвер не может вывести окно через Vulkan, доступен резервный вывод через EGL и OpenGL ES. При программном рендеринге нагрузка на процессор может вырасти. Настройки графики Android при этом не меняются. Для локального запуска Android-приложений TapShift использует Waydroid хоста в сессии Wayland.

Для обычного запуска нужен системный FUSE и помощник монтирования. В минимальной системе Arch его предоставляет пакет `fuse3`. Если FUSE недоступен, откройте настройки установленного TapShift в Gear Lever и добавьте аргумент запуска `--appimage-extract-and-run`. В этом режиме AppImage распаковывается во временную папку при каждом запуске. [Документация AppImage о FUSE](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)

## Обновление и удаление

Откройте TapShift в Gear Lever. Для обновления выберите **Update** и подтвердите замену. Для удаления выберите **Remove**. Gear Lever удаляет приложение, запись в меню и значок. Профиль управления TapShift и данные Waydroid находятся отдельно от установочного файла. [Документация Gear Lever](https://gearlever.mijorus.it/)

Канал обновлений использует опубликованные обычные релизы GitHub, включая версии 0.x. Черновики и релизы с отметкой *Pre-release* доступны только соответствующим пользователям или при ручной загрузке. Сборку, выложенную как предварительный релиз, можно скачать из GitHub и заменить через Gear Lever вручную. [Параметры GitHub Releases](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)

## Google Play в нативном Waydroid на Bazzite

Запустите TapShift в обычной графической сессии Bazzite. Для этого сценария нужен системный пакет Waydroid.

1. Если Waydroid ещё не подготовлен, выберите **Google Play → Установить Android с Google Apps**. Системная служба Waydroid загрузит штатный образ для личного использования. Если система запросит права администратора, подтвердите запрос в системном диалоге. TapShift дождётся загрузки Android и проверит наличие Google Play. Если у вас уже есть подготовленный контейнер с Google Play, переходите к следующему шагу. [Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/Waydroid_Setup_Guide/) · [Лицензирование Waydroid](https://waydro.id/licensing.html)
2. Сохраните данные открытых Android-приложений, если TapShift предупреждает о перезапуске сессии. В GNOME TapShift выбирает режим одного окна. Waydroid получает размер рабочей области от композитора Wayland. Явные настройки ширины и высоты сохраняются.
3. Нажмите **Проверить и открыть Play** в AppImage. Если Waydroid запросит отладку, сверьте отпечаток открытого ключа в окне **Allow USB debugging?** с отпечатком текущей проверки в TapShift. При совпадении подтвердите запрос в течение минуты. Оставьте **Always allow from this computer** выключенным. При несовпадении нажмите **Cancel** в Android и **Отменить проверку** в TapShift. В режиме одного окна за диалогом может быть виден домашний экран Android.
4. Если Waydroid уже подключён к авторизованному ADB, достаточно **Открыть Google Play**. При отсутствии ADB эта кнопка позволяет открыть главный экран магазина без проверки подписи. В такой магазин не вводите данные аккаунта. Подпись пакета и сертификация устройства проверяются отдельно. Если устройство не сертифицировано или происхождение среды неизвестно, остановитесь до входа в аккаунт.
5. В поддерживаемой среде откройте **Brawl Stars** от **Supercell**. Если доступна кнопка **Установить**, нажмите её и после установки нажмите **Играть**. [Сквозная проверка](play-validation.md#linux-без-телефона)

Для разового подключения нужны штатная сеть Waydroid (`waydroid0`, `192.168.240.0/24`), команда `ip` из iproute2 и уже включённая в образе защита ADB с подтверждением. TapShift не включает отладку в Android. Команда **Отключить ADB**, смена среды и закрытие TapShift завершают его собственное подключение. Для повторного запуска установленной игры откройте **Brawl Stars → Проверить и запустить**. При отсутствии подключения TapShift запросит разовую отладку только после обнаружения пакета игры и точки входа в магазин. Разрешайте её только после своего запроса, без постоянного доверия. Это подключение закроется после проверки запуска или ошибки. Если магазин уже проверен через действующее подключение, выберите **Запустить Brawl Stars**.

Если настройку начали вне TapShift, завершите её штатными средствами Waydroid. Во внешнем мастере Waydroid используйте `https://ota.waydro.id/system` в поле **System OTA** и `https://ota.waydro.id/vendor` в поле **Vendor OTA**. Для установки с магазином тип образа называется **Android with Google Apps**. [Руководство Waydroid](https://docs.waydro.id/)

При системной ошибке Waydroid сверяйтесь с инструкцией Bazzite. Сертификацию устройства показывает сам магазин. При отказе Google Play зафиксируйте сообщение и остановите проверку установки. [Настройка Waydroid в Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/Waydroid_Setup_Guide/) · [Сертификация Play Protect](https://support.google.com/android/answer/7165974?hl=en)

При настройке окна TapShift может создать `wayland_keyboard.kl` в профиле данных Waydroid, доступном текущему пользователю. Эта раскладка убирает штатные назначения META_LEFT и META_RIGHT для Super в Android. При наличии раскладки устройства TapShift использует её. Сочетания GNOME задаются рабочим столом. [Механизм раскладок Android](https://source.android.com/docs/core/interaction/input/key-layout-files)

После отмены или тайм-аута Android 13 может оставить старый диалог на экране. Нажмите в нём **Cancel** до новой попытки. TapShift создаёт отдельный ключ для каждого временного сервера. Формат отпечатка соответствует [системному диалогу Android 13](https://android.googlesource.com/platform/frameworks/base/+/refs/heads/android13-release/services/core/java/com/android/server/adb/AdbDebuggingManager.java). У магазина и игры TapShift отдельно проверяет сертификаты подписи по SHA-256.

Командная строка создаёт разовое подключение ADB только по явному запросу `store --verify`. Если во время запуска Android стало доступно уже авторизованное подключение Waydroid, TapShift проверит подпись магазина через него и оставит его открытым. При смене сессии или потере подтверждения активного профиля повторите проверку вручную.

- `./TapShift-x86_64.AppImage pc setup` запускает штатную установку Android с Google Apps через службу Waydroid и проверяет наличие магазина после загрузки Android.
- `./TapShift-x86_64.AppImage store` открывает Play в готовой среде.
- `./TapShift-x86_64.AppImage store --verify` выполняет ту же проверку, что и кнопка **Проверить и открыть Play**. Если Android запросит разрешение, подтвердите его только в своём Waydroid на один раз. TapShift открывает ссылку на Brawl Stars только в проверенном Google Play. Команда закрывает собственное временное подключение при выходе. Подтверждение экрана входа ничего не говорит о доступности установки игры.
- `./TapShift-x86_64.AppImage store --enable-windows` разрешает перезапуск Waydroid, если настройки окна нужно применить к работающей сессии. Сначала сохраните данные открытых Android-приложений.
- `./TapShift-x86_64.AppImage doctor` показывает состояние Android, ABI и графические свойства.

## Сборка пакета

Если компоненты уже скачаны, задайте `TAPSHIFT_APPIMAGE_INPUTS` с путём к каталогу, содержащему `appimagetool`, `runtime-x86_64` и `platform-tools.zip` указанных ниже версий. Упаковщик использует локальные копии и сверяет их SHA-256. При отсутствии файла или несовпадении суммы сборка остановится. В этом режиме на этапе упаковки `curl` не требуется.

Соберите исполняемый файл на x86-64 Linux. Для публикуемой сборки используйте Ubuntu 24.04 или среду со столь же старой glibc. Пакет сохраняет требования ELF к ABI системы сборки. Скрипту нужны `curl`, `file`, `unzip`, Git и утилиты GNU. При наличии `appstreamcli` метаданные проверяются локально без обращения к внешним ссылкам. Из архива Android Platform Tools 37.0.3 для Linux в обе сборки входят только `adb` и полный `NOTICE.txt`. Сборщик проверяет SHA-256 архива и обоих файлов. Для проверки готового пакета предусмотрен `python3 packaging/linux/check-adb-worker.py dist/TapShift-x86_64.AppImage`. [Исходники ADB](https://android.googlesource.com/platform/packages/modules/adb/) · [Условия SDK Google, п. 3.5](https://developer.android.com/studio/terms)

Скрипт загружает `appimagetool` 1.9.1 и runtime 20251108 из официальных релизов AppImage, проверяет их SHA-256 и использует валидатор и упаковщик из проверенного инструмента. Запись идёт в переданный каталог вывода. [appimagetool 1.9.1](https://github.com/AppImage/appimagetool/releases/tag/1.9.1) · [Runtime 20251108](https://github.com/AppImage/type2-runtime/releases/tag/20251108)

```sh
cargo build --locked --release
packaging/linux/build-appimage.sh target/release/tapshift dist
dist/TapShift-x86_64.AppImage --appimage-extract-and-run --version
dist/TapShift-x86_64.AppImage --appimage-updateinformation
```

Для опубликованного релиза загрузите `TapShift-x86_64.AppImage` и `TapShift-x86_64.AppImage.zsync` вместе. Канал `gh-releases-zsync` ищет эти имена. При одинаковом ELF и `SOURCE_DATE_EPOCH` время файлов, файловой системы и заголовка zsync фиксировано. По умолчанию используется время текущего коммита. [Спецификация обновлений AppImage](https://docs.appimage.org/packaging-guide/optional/updates.html)

Внутри AppImage каталог `usr/share/licenses/tapshift` содержит лицензии TapShift, зависимостей Rust, шрифта, AppImage runtime и libfuse. Исходники и инструкции сборки AppImage runtime, включая патч libfuse, доступны в закреплённой версии upstream. Пакет можно распаковать через `--appimage-extract` и переупаковать через `appimagetool --runtime-file` с самостоятельно собранной версией runtime. [Исходники AppImage runtime](https://github.com/AppImage/type2-runtime/tree/20251108) · [Инструкции сборки](https://github.com/AppImage/type2-runtime/blob/20251108/BUILD.md) · [Исходники libfuse 3.15.0](https://github.com/libfuse/libfuse/releases/tag/fuse-3.15.0)

## Результаты проверки

На Bazzite 45 AppImage запустился через нативную сессию Wayland и Vulkan на Intel Arc B390. Среда запуска команд запретила монтирование FUSE, поэтому использовался режим распаковки. Для одного и того же ELF в 20 запусках `--version` медиана составила 1,34 мс для бинарника и 19,61 мс через AppImage с распаковкой.

В отдельной KVM-машине с официальным образом Arch Linux от 1 декабря 2026 года AppImage запустился через FUSE 3.18.3 и открыл окно в Weston 15.0.1 через программный Vulkan llvmpipe. Команды `--version` и `doctor` успешно завершились. В серии из 20 запусков каждого варианта медианы CLI составили 0,75 мс для исходного ELF, 10,62 мс через FUSE и 13,04 мс с распаковкой. На Fedora Cloud 45 в KVM успешно выполнены `--version` и `doctor` через AppImage с распаковкой. [Образы Arch](https://wiki.archlinux.org/title/Arch_Linux_on_a_VPS#Official_Arch_Linux_cloud_image)

Две сборки одного пакета с одинаковым ELF и временем сборки совпали побайтно, включая `.zsync`. В изолированной графической сессии проверены установка и удаление через кнопки Gear Lever 4.6.2, создание и удаление записи меню и значка. Отдельная проверка распознала встроенный канал GitHub и обновила 0.1.0 до 0.2.0 из локального HTTP-источника с сохранением пути к файлу. Публичный цикл обновления через GitHub Releases требует двух опубликованных релизов. [Проверки TapShift](testing.md)
