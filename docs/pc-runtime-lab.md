# Автоматический стенд Android на ПК

[`tools/pc-runtime-lab/run.py`](../tools/pc-runtime-lab/run.py) поднимает из чистого образа Fedora Cloud отдельный гость QEMU/KVM, устанавливает Waydroid и проверяет аппаратный Vulkan внутри Android 13 VANILLA. Для запуска Android можно использовать проверяемый бинарник TapShift. Лаборатория работает на самом ПК и использует виртуальный дисплей Weston. Сценарий подтверждает загрузку Android и выполнение команд на GPU. Сквозная проверка Google Play, Brawl Stars и производительности игры остаётся открытой. [Результаты ручного стенда](arc-runtime-lab.md) · [Интеграция Google Play](pc-google-play.md)

## Запуск

На Bazzite x86-64 с Intel Arc нужны доступные пользователю `/dev/kvm` и DRM render node, Intel Mesa Vulkan, OVMF в `/usr/share/edk2/ovmf`, Python 3.11+, Bubblewrap, OpenSSH, `mkfs.vfat` и `mcopy`. Для Fedora-гостя нужен доступ к репозиториям Fedora по сети. QEMU получает 4 vCPU, 4 ГиБ памяти и разреженный диск объёмом до 24 ГиБ. Драйвер `xe` требует Linux 6.16+ и `honor-guest-pat=on`. [Mesa Venus](https://docs.mesa3d.org/drivers/venus.html#requirements)

1. Подготовьте подписанные пакеты Fedora 45 QEMU и virglrenderer. Проверенный комплект использовал QEMU 11.1.3, virglrenderer 1.3.0, `qemu-img`, `qemu-common`, `qemu-system-x86-core`, `qemu-ui-opengl`, `qemu-ui-egl-headless`, `qemu-device-display-virtio-gpu`, `qemu-device-display-virtio-gpu-pci`, `qemu-device-display-virtio-gpu-gl` и `qemu-device-display-virtio-gpu-pci-gl`. Включите зависимости, которых нет в системе. Проверьте `rpmkeys --checksig` с ключами Fedora и извлеките RPM в один пользовательский каталог `QEMU_ROOT`. В нём должны оказаться `usr/bin/qemu-system-x86_64`, `usr/bin/qemu-img` и `usr/libexec/virgl_render_server`. [Подробности QEMU и Venus](arc-runtime-lab.md#запуск-qemu-на-bazzite)
2. Подготовьте официальный Fedora Cloud Base 45-1.4 x86-64 qcow2 и официальные Waydroid VANILLA и MAINLINE для x86-64. Сохраните файлы как `fedora45.qcow2`, `system.zip` и `vendor.zip`. Версии и SHA-256 закреплены в `run.py`. Загрузчик ниже получает эти версии и переиспользует файлы с совпадающими хешами. [Fedora Cloud](https://fedoraproject.org/cloud/download/) · [Waydroid VANILLA](https://ota.waydro.id/system/lineage/waydroid_x86_64/VANILLA.json) · [Waydroid MAINLINE](https://ota.waydro.id/vendor/waydroid_x86_64/MAINLINE.json)

```bash
python3 -B tools/pc-runtime-lab/fetch-images.py --images "$IMAGES"
cargo build --release --locked
python3 tools/pc-runtime-lab/run.py \
  --images "$IMAGES" --qemu-root "$QEMU_ROOT" \
  --tapshift target/release/tapshift
```

С `--tapshift` гостевой композитор стартует первым. Затем `tapshift pc start` от обычного пользователя запускает остановленную Android-сессию и ждёт её готовности. Стенд выполняет Vulkan-пробу, `tapshift doctor` и проверяет, что `tapshift launch` на VANILLA возвращает ошибку об отсутствии Google Play. Для проверки одного Android и GPU опустите `--tapshift`. Если SSH-порт `44277` занят, используйте `--port`. Номер DRM-устройства можно указать через `--render-node`.

Стенд печатает приватный каталог с логами в `/var/tmp/tapshift-pc-lab.*`. `qemu.log` и `serial.log` показывают загрузку гостя, `setup.log` — установку RPM и подготовку Waydroid, `android.log` — запуск Android, `vulkan.log` — ответ нативной пробы. Стенд выключает Fedora после проверки и удаляет секреты одноразового SSH. В каталоге остаётся отдельный qcow2-слой для разбора результатов. После разбора каталог можно удалить.

## Устройство стенда

Bubblewrap предоставляет QEMU выбранный `/dev/dri/renderD*`, `/dev/kvm`, библиотеки и рабочий каталог. Входящий SSH доступен только на loopback и проверяет открытый ключ одноразового гостя. Исходящие соединения гостя идут через QEMU user-mode networking для установки пакетов. Гостю технически доступны сетевые службы хоста и локальной сети. Fedora загружается с привязкой к исходному диску в режиме чтения. Установка RPM и Waydroid выполняется внутри гостя, SELinux Fedora остаётся в режиме enforcing. Android читает закреплённые VANILLA и MAINLINE из штатного каталога Waydroid для заранее подготовленных образов. [Образы Waydroid](https://docs.waydro.id/faq/using-custom-waydroid-images)

Waydroid получает виртуальный GPU от QEMU. Android OpenGL ES работает через VirGL, Vulkan — через Venus. GCC внутри Fedora связывает `vk_probe.c` с `libvulkan.so` гостевого Android. Проба передаёт `vkCmdFillBuffer`, ждёт fence и сверяет 4096 байт. Доступ к файлам Android обеспечивает `lxc-attach` внутри одноразовой Fedora. На хост передаётся текстовый отчёт пробы. [Исходник Vulkan-пробы](../tools/android-probe/vk_probe.c) · [Графический тракт](arc-runtime-lab.md)

Нативный Waydroid убирает Fedora-гостя из цепочки. Для его профиля Intel Arc B390 требуется отдельный прогон. Cuttlefish из AOSP поддерживает KVM и GfxStream для OpenGL и Vulkan, а документированная установка хоста рассчитана на пакеты Debian, системные группы и перезагрузку. ReDroid публикует GPU-ускоренный Android-контейнер и в инструкции запуска использует привилегированный контейнер. Для их сравнения с текущим стендом нужны отдельные прогоны на одинаковом оборудовании. [Waydroid на Bazzite](https://docs.bazzite.gg/Installing_and_Managing_Software/Waydroid_Setup_Guide/) · [Cuttlefish](https://source.android.com/docs/devices/cuttlefish/get-started) · [Cuttlefish GPU](https://source.android.com/docs/devices/cuttlefish/gpu) · [ReDroid](https://github.com/remote-android/redroid-doc)

## Проверка на Intel Arc B390

10 декабря 2026 года на Bazzite 45 с Intel Arc B390 проверен чистый qcow2-слой и Waydroid 1.6.3. `tapshift pc start` запустил остановленную Android-сессию и подтвердил её готовность. От запуска QEMU до SSH прошло 10,4 с. Этап запуска композитора и Android занял 18,8 с. С подготовкой Fedora и установкой пакетов по сети Android загрузился за 93,5 с от запуска QEMU. В конце Fedora штатно выключилась, а SHA-256 исходного диска остался прежним. [Вывод прогона](evidence/arc-b390/pc-runtime.txt)

| Проверка | Измеренный результат |
| --- | --- |
| Vulkan внутри Android | Intel Arc B390 `8086:b080` через Venus, Vulkan 1.4.334, все 4096 байт совпали после `vkCmdFillBuffer` |
| OpenGL ES внутри Android | В отдельном чистом прогоне SurfaceFlinger сообщил OpenGL ES 3.2 через VirGL и Intel Arc B390 |
| Активная частота Android | В том же прогоне виртуальный дисплей Weston работал в режиме 120,00001 Гц |
| ABI | `x86_64,x86`, Native Bridge `0` |
| Fedora | SELinux `Enforcing` |
| `tapshift launch` на VANILLA | Код выхода 1, диагностика об отсутствии запускаемого Google Play |

Оконный режим и доставку событий ввода проверяли отдельным прогоном. [Результаты проверки ввода](pc-input.md)
