# Установка TapShift на Linux

## Установка и запуск

1. Скачайте `TapShift-x86_64.AppImage` со страницы релизов. Архив исходников и файл `.zsync` предназначены для сборки и обновлений. [Релизы TapShift](https://github.com/pluseight8/TapShift/releases)
2. Откройте скачанный файл в **Gear Lever** и нажмите **Move to the app menu** («Добавить в меню приложений»). На Bazzite Gear Lever доступен в Bazaar. На Fedora и Arch его можно установить из Flathub через графический менеджер приложений с подключённым Flathub. [Gear Lever на Flathub](https://flathub.org/apps/it.mijorus.gearlever) · [Инструкция Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/AppImage/)
3. Запустите TapShift из меню приложений. Для запуска переносимой копии достаточно разрешить исполнение файла в его свойствах и открыть его в файловом менеджере. [Инструкция AppImage](https://docs.appimage.org/user-guide/run-appimages.html)

Пакет рассчитан на обычный рабочий стол Linux x86-64 с драйвером Vulkan, библиотеками udev и системным обработчиком веб-ссылок. Для локального запуска Android-приложений используется Waydroid хоста. Установка TapShift даёт доступ к веб-карточке Google Play и проверке состояния Waydroid. Локальная установка и обновление Brawl Stars зависят от Google Play в предоставленной среде Android.

Для обычного запуска нужен системный FUSE и помощник монтирования. В минимальной системе Arch его предоставляет пакет `fuse3`. Если FUSE недоступен, откройте настройки установленного TapShift в Gear Lever и добавьте аргумент запуска `--appimage-extract-and-run`. В этом режиме AppImage распаковывается во временную папку при каждом запуске. [Документация AppImage о FUSE](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)

## Обновление и удаление

Откройте TapShift в Gear Lever. Для обновления выберите **Update** и подтвердите замену. Для удаления выберите **Remove**. Gear Lever удаляет приложение, запись в меню и значок. Профиль управления TapShift и данные Waydroid находятся отдельно от установочного файла. [Документация Gear Lever](https://gearlever.mijorus.it/)

Канал обновлений использует опубликованные обычные релизы GitHub, включая версии 0.x. Черновики и релизы с отметкой *Pre-release* доступны только соответствующим пользователям или при ручной загрузке. Сборку, выложенную как предварительный релиз, можно скачать из GitHub и заменить через Gear Lever вручную. [Параметры GitHub Releases](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)

## Инженерная проверка нативного Waydroid на Bazzite

Для нового тестового профиля Bazzite с Waydroid и активной сессией Wayland. Следующие команды инициализируют Android на хосте и требуют системных прав. Используйте их только при отсутствии существующей установки Waydroid.

```sh
sudo waydroid init -s VANILLA -c https://ota.waydro.id/system -v https://ota.waydro.id/vendor
sudo restorecon -R /var/lib/waydroid
sudo systemctl start waydroid-container.service
./TapShift-x86_64.AppImage pc start
./TapShift-x86_64.AppImage doctor
```

Для Arc B390 ожидается сопоставление хостового драйвера `xe` с Vulkan HAL `intel`. Проверьте выполнение Vulkan-команды внутри Android по инструкции стенда. Этот профиль предназначен для проверки Android и GPU и не содержит Google Play. Для теста без изменений хостовой системы используйте изолированный стенд. [Настройка Waydroid в Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/Waydroid_Setup_Guide/) · [Выбор Android-среды](runtime-architecture.md) · [Лабораторный стенд](pc-runtime-lab.md)

## Сборка пакета

Соберите исполняемый файл на x86-64 Linux. Для публикуемой сборки используйте Ubuntu 24.04 или среду со столь же старой glibc. Пакет сохраняет требования ELF к ABI системы сборки. Скрипту нужны `curl`, `file`, Git и утилиты GNU. Он загружает `appimagetool` 1.9.1 и runtime 20251108 из официальных релизов AppImage, проверяет их SHA-256 и использует валидатор и упаковщик из проверенного инструмента. Запись идёт в переданный каталог вывода. [appimagetool 1.9.1](https://github.com/AppImage/appimagetool/releases/tag/1.9.1) · [Runtime 20251108](https://github.com/AppImage/type2-runtime/releases/tag/20251108)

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
