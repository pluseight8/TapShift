# Android с ARM64 на Linux x86-64

TapShift поддерживает отдельный профиль Guesthouse с LineageOS 24 / Android 17 и открытым ARM64-мостом Digitalis. Профиль использует KVM и QEMU с VirGL/Venus. Он изолирован от рабочего Waydroid и хранит свои диски, настройки и сокеты под текущим пользователем. В профиле выключена интеграция microG и отсутствует сеть. Google Play и Brawl Stars в этот профиль не входят. [Документация образа Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/guest/android/README.md) · [Digitalis](https://digitalisx64.github.io/)

## Подготовка и откат

На Bazzite 45 и Fedora 45 TapShift может сам подготовить Guesthouse и `qemu-img` из закреплённых RPM. Он проверяет размер, SHA-256 и подпись каждого пакета, затем извлекает нужные утилиты в каталог пользователя. При обрыве соединения повторно загружается только текущая часть пакета. Системные скрипты установки RPM при этом не запускаются. [Установка и ключи Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/docs/install.md) · [Подписанный `qemu-img` Fedora](https://kojipkgs.fedoraproject.org/packages/qemu/11.1.3/1.fc45/data/signed/f577861e/x86_64/qemu-img-11.1.3-1.fc45.x86_64.rpm)

Профилю нужны системная прошивка `edk2-ovmf` и пользовательский доступ к `/dev/kvm` и render-устройству GPU. Автоустановка использует `curl`, `rpmkeys`, `rpm2cpio` и `cpio`. Полный комплект Guesthouse с поставляемым QEMU и `qemu-img` из `PATH` можно использовать на других дистрибутивах Linux. Для интерактивного запуска нужны Wayland и `guesthouse-screen`.

Для управляемого Guesthouse 0.19.1 AppImage включает исправленный просмотрщик. В Android передаются нажатия обычных клавиш, а Super остаётся у хоста. Когда композитор задерживает освобождение буферов, просмотрщик берёт последний кадр после `wl_buffer.release`. Android отрисовывает OpenGL ES и Vulkan на GPU. Просмотрщик получает пиксели через QEMU D-Bus и отправляет их композитору через общую память `wl_shm`. [Сборка просмотрщика](../tools/guesthouse-screen/REBUILD.md) · [Протокол экрана QEMU](https://www.qemu.org/docs/master/interop/dbus-display.html)

```sh
tapshift pc arm64 prepare
tapshift pc arm64 start --headless
tapshift pc arm64 status
tapshift pc arm64 stop
```

TapShift проверяет зависимости, загружает закреплённый образ объёмом около 1,3 ГиБ с сервера автора и сверяет его длину и SHA-256 с каталогом Guesthouse. После прерывания `prepare` повторно использует полностью скачанные части образа. Для нового профиля TapShift применяет исправление запуска SurfaceFlinger к временному диску и проверяет SHA-256 результата. Профиль становится активным после создания обоих дисков и выключения сети. `start --headless` ждёт сигнала загрузки Android из журнала ВМ. Если Guesthouse подтвердит остановку ВМ до загрузки, TapShift сразу покажет состояние и путь к журналу. `start` без флага открывает окно. [Закреплённая версия образа](https://github.com/ruxnlabs/guesthouse/blob/6afddf854a419fa19f6f19dc120952d07210cc07/shared/catalog/src/android.rs)

При запуске Android TapShift задаёт `honor-guest-pat=auto` в поставляемом QEMU. В этом режиме QEMU разрешает учитывать тип памяти гостя, когда ядро KVM поддерживает эту возможность. TapShift использует приватную копию комплекта QEMU с подходящими библиотеками и рендерером. Копия переиспользуется до обновления комплекта Guesthouse. Запуск и изоляцию ВМ обслуживает Guesthouse. Настройка вступает в силу при следующем запуске остановленного профиля. [Требования Mesa Venus](https://docs.mesa3d.org/drivers/venus.html)

- `stop` даёт Android до 105 секунд на завершение загрузки, если выключение запрошено сразу после старта. Затем выключение выполняет Guesthouse. Он сообщает, если ВМ пришлось выключить принудительно.
- `update` сравнивает версию диска активной среды с версией в установленном TapShift. При смене версии подготавливает новый профиль, проверяет его загрузку в фоне и переключает указатель после штатного выключения проверочной ВМ. Данные прежнего профиля доступны после отката и восстановления этого профиля.
- `repair` подготавливает чистый профиль даже при повреждении указателя активной среды. Профили с запущенной ВМ нужно сначала остановить. Системный диск и диск данных старой среды сохраняются вместе, поскольку ключ шифрования данных привязан к системному диску.
- Если пропал файл управляемого комплекта Guesthouse, `prepare` скачивает, проверяет и атомарно заменяет комплект после остановки профилей. Существующий профиль сохраняет оба диска. `status` и `stop` продолжают работать, если сам `guesthouse-vm` доступен.
- Если TapShift обнаружит повреждение приватной копии QEMU, `prepare` или следующий запуск создаст новую копию из установленного Guesthouse. Запущенная ВМ сохраняет свой путь к QEMU, поэтому её по-прежнему можно остановить. Старые копии остаются в приватном кэше. Профиль и данные Android хранятся отдельно.
- `profiles` показывает сохранённые профили. `rollback` останавливает активный профиль и деактивирует его. `restore PROFILE` возвращает выбранный профиль после проверки дисков, UEFI и сетевых настроек. При повреждении указателя можно использовать `profiles`, при необходимости остановить профиль командой `stop PROFILE` и выполнить `restore PROFILE`.

## Совместимость и графика

| Среда | Что установлено |
| --- | --- |
| Waydroid Android 13 и Teto A13 | ARM64-код реально выполняется. Порт меняет вызовы JNI в ART и использует заглушки для части Vulkan 1.4. Проверка базового Vulkan эти заглушки не устраняет. [Ограничения порта](https://github.com/YuryenUcahh/teto-waydroid-a13/blob/v1.0.0/BUILDING.md) |
| Waydroid Android 16 и новее | Официальный x86-64 OTA пока публикует Android 13. Сторонние сборки WayDroid-ATV для Android 16 и 17 включают проприетарный `libndk_translation` и Widevine. Конфигурация меняет fingerprint. Подходящий путь для Waydroid — собственный образ Android 16 QPR2 или новее с Digitalis, Vulkan и EGL/GLES из той же ветки Android. [Waydroid OTA](https://ota.waydro.id/system/lineage/waydroid_x86_64/VANILLA.json) · [Конфигурация ATV](https://github.com/WayDroid-ATV/android_device_waydroid_waydroid/blob/lineage-24.0/device.mk) · [Интеграция Digitalis](https://digitalisx64.github.io/docs.html) |
| Droidloom Android 17 и Teto | Применим для изучения моста и работы с Mesa. Опубликованный runtime переписывает свойства сборки и задаёт гостю синтетический Verified Boot. TapShift использует другой образ. [Свойства Android](https://github.com/denialwm/droidloom/blob/v0.1.0-64/runtime/droidloom-supervisor/src/app_properties.rs) · [Аргументы загрузки](https://github.com/denialwm/droidloom/blob/v0.1.0-64/runtime/droidloom-supervisor/src/development.rs) |
| OpenBook Android 17 и Digitalis | Подписанный preview.4 выполнил ARM64 JNI в ВМ с SELinux Enforcing. Графические проверки в штатном профиле обнаружили SwiftShader. При попытке Venus на Arc B390 SurfaceFlinger остановил загрузку из-за ошибки выделения буфера. [Релиз](https://github.com/Mhsbrian/OpenBook/releases/tag/v0.1.0-preview.4) |
| Guesthouse Android 17 и Digitalis | На Bazzite с Intel Arc B390 подтверждены ARM64 JNI, OpenGL ES 3.2 через VirGL и корректное чтение Vulkan-буфера после предварительной записи CPU через Venus с `honor-guest-pat=auto`. [Графический стек Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/docs/android.md) |

На Bazzite с Intel Arc B390 `8086:b080` собственный ARM64 APK прошёл CPU, GLES и Vulkan в отдельной Fedora 45 с Waydroid Android 13 VANILLA и Teto. GLES 3.2 через VirGL сверил 16 байт пикселей. Vulkan 1.4.334 через Venus сверил 4096 байт после выполнения команды GPU. Secure Boot и SELinux хоста оставались включены. В гостевой Fedora SELinux был `Enforcing`, а `getenforce` внутри контейнера Android сообщил `Disabled`. [Сборка и запуск проб](../tools/arm64-probe/README.md)

На копии того же стенда проверили пересобранную пару прокси Teto для штатного загрузчика Vulkan API 33. Библиотеки покрывают 232 его функции и работают без `libvk2.so`. ARM64-проба проверила OpenGL ES 3.2, динамический `vkCmdFillBuffer` и чтение двух буферов по 4096 байт после записи CPU через Venus на Arc B390. Штатный Waydroid с Google Play на хосте в этом испытании не использовался. Порт Android 13 по-прежнему содержит замену JNI-вызовов внутри ART и остаётся стендом разработки. В штатном API 33 Native Bridge получает сигнатуру метода, по которой невозможно надёжно выбрать ABI `@CriticalNative`. В Android 15 штатный ART выбирает подходящий тип вызова при регистрации через Native Bridge. [Воспроизводимая сборка](../tools/a13-vulkan/README.md) · [Интерфейс API 33](https://android.googlesource.com/platform/art/+/refs/tags/android-13.0.0_r1/libnativebridge/include/nativebridge/native_bridge.h) · [ART Android 15](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/jni/jni_internal.cc)

В существующем профиле Guesthouse Android 17 (API 37) завершили мастер настройки без окна на рабочем столе, включили штатную отладку и подтвердили ключ локального ADB в гостевом интерфейсе. Android сохранил SELinux `Enforcing` и `ro.adb.secure=1`. Программный контроль через SwiftShader прошёл ARM64 JNI и был отклонён обеими аппаратными пробами. После перезапуска с Arc B390 все три прогона ARM64 подтвердили вычисление JNI, 16 байт OpenGL ES через VirGL 3.2 и два шаблона по 4096 байт через Venus Vulkan 1.4.334 (`8086:b080`). Контрольный x86‑64 JNI-тест с тем же Vulkan-кодом также прошёл.

С `honor-guest-pat=off` предварительная запись CPU воспроизвела сбой на обоих ABI. Гость после команды GPU прочитал инвертированный шаблон `0xd64f85b2` вместо `0x29b07a4d`. С `auto` на той же связке QEMU 11.1.3, Android 17 и Intel Arc B390 прошли 16 из 16 запусков подписанного ARM64 APK с Vulkan, по восемь с предварительной записью и без неё. Каждый запуск сверил два шаблона по 4096 байт. Контрольная нативная программа x86‑64 в госте прошла все 20 проверок буфера. Mesa документирует, что драйвер `xe` требует поддержки гостевого PAT в KVM для отображённой памяти Venus. [Модель памяти Venus](https://docs.mesa3d.org/drivers/venus.html) · [API KVM](https://docs.kernel.org/virt/kvm/api.html) · [Сборка APK](../tools/arm64-probe/README.md)

При запуске через `tapshift pc arm64 start --headless` на Bazzite Android загрузился под Landlock 11. Фоновый D-Bus клиент получил два различных кадра Android 1920×1080 через `ScanoutMap` и `UpdateMap` после ввода в тестовую ВМ. QMP `screendump` ищет программную поверхность. Для GL scanout он может возвращать `no surface` при рабочем выводе через D-Bus. В диагностическом запуске остаются сообщения VirtIO `RESOURCE_MAP_BLOB` с `EINVAL`. Стабильность длительной игровой нагрузки требует отдельной проверки. [Код QMP](https://github.com/qemu/qemu/blob/v11.1.3/ui/ui-qmp-cmds.c#L359) · [Код GL scanout](https://github.com/qemu/qemu/blob/v11.1.3/ui/console.c#L1375)

## Режим 120 Гц

В штатном Guesthouse 0.19.1 настройка `refresh` применяется к Windows. Для проверки Android использовали тот же профиль с локальной сборкой QEMU 11.1.3. В неё вошли патчи из релиза Guesthouse и перенос интерфейса `org.qemu.Display1.UIInfo`. До запуска гостевых CPU через `UIInfo.Apply` задали 1920×1080 и 120 000 мГц. Android прочитал из EDID режим 119,999 Гц. [Настройка Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/docs/headless.md) · [Патч QEMU](https://github.com/qemu/qemu/commit/378eb3d0db28f73d60b656bd017a3aca8e5e1a95)

Android исходно выбрал 60 Гц. В госте временно задали `peak_refresh_rate=120.0` и `min_refresh_rate=119.99` и выбрали режим 1920×1080 через `cmd display`. SurfaceFlinger сообщил активные 120 Гц и интервал VSync около 8,33 мс. Фоновый D-Bus клиент получил кадр в этом режиме. Vulkan с предварительной записью CPU и OpenGL ES прошли на той же сборке при активных 60 Гц. Во время загрузки SurfaceFlinger один раз аварийно завершился и восстановился. Устойчивый вывод 120 FPS и поставка этого режима в TapShift пока остаются открытыми.

Патч `fixed-refresh-rate` позволяет задать единственный режим виртуального дисплея ещё до загрузки Android. На Arc B390 Android 17 выбрал 1920×1080 и 120 Гц самостоятельно. SurfaceFlinger сообщил интервал VSync 8 333 373 нс. При активных 120 Гц проверочный ARM64 APK выполнил вычисление JNI, чтение пикселей OpenGL ES через VirGL и проверку двух буферов по 4096 байт после записи CPU через Vulkan Venus. Фоновый клиент получил изображение через D-Bus, `guesthouse-jail` работал под Landlock 11. Проверен виртуальный дисплей. Измерение FPS Brawl Stars остаётся открытым. [Патч и сборка](../tools/qemu-fixed-refresh/README.md)

Отдельный `TapShift-x86_64-120Hz.AppImage` на Bazzite 45 и Fedora 45 проверяет и использует изменённый QEMU вместе с рендерером и библиотеками из подписанного Guesthouse 0.19.1. Он задаёт виртуальному дисплею 1920×1080 при 120 Гц на время запуска. На Bazzite с Arc B390 проверили оба варианта на профиле с сохранённым режимом 3840×2160. Сборка 120 Гц получила кадр 1920×1080. Обычная сборка корректно остановила ту же ВМ и запустила профиль снова в сохранённом разрешении. У варианта 120 Гц своё имя и отдельный архив исходников. Канал автообновления настроен для обычной сборки.

```bash
bash tools/qemu-fixed-refresh/build-release.sh dist/qemu-120-bundle
bash tools/guesthouse-screen/build.sh dist/guesthouse-screen-bundle
cargo build --locked --release
TAPSHIFT_GUESTHOUSE_SCREEN_BUNDLE=dist/guesthouse-screen-bundle \
  packaging/linux/build-appimage.sh target/release/tapshift dist/arm64-120 dist/qemu-120-bundle
```

В штатном образе `init` может запустить SurfaceFlinger до выбора реализации EGL для Mesa. При неблагоприятном порядке выполнения процесс аварийно завершается внутри `eglGetDisplay`, а Android повторяет запуск через пять секунд. TapShift запускает SurfaceFlinger после выбора EGL и старта аллокатора minigbm. Исправление применяется при подготовке нового профиля. Для ранее подготовленного профиля его устанавливает `update`. [Исправление гостевого образа](../tools/guesthouse-android/README.md) · [Каталог Guesthouse 0.19.2](https://github.com/ruxnlabs/guesthouse/blob/v0.19.2/shared/catalog/src/android.rs)

## Google Play

На штатном Waydroid GAPPS пользователь получил сообщение `Couldn't fix device certification issue`. Отдельный профиль Android 17 не устраняет сертификацию устройства. Установка оригинальной Brawl Stars остаётся открытой до допуска со стороны официального магазина. Матч, управление, FPS и задержка в самой игре пока не измерены. [Правила сертификации Google](https://support.google.com/googleplay/answer/7165974) · [Лицензирование Waydroid](https://waydro.id/licensing.html)
