# Аппаратная графика Android на Intel Arc B390

## Что подтверждено

10 декабря 2026 года на Bazzite 45 с Intel Arc B390 (Panther Lake, PCI `8086:b080`), драйвером `xe` и Mesa 26.3.1 запущен одноразовый стенд Fedora Cloud 45 в QEMU 11.1.3/KVM. Внутри Fedora работали Waydroid 1.6.3, официальный Android 13 VANILLA и Weston 15.0.1. Привилегии использовались внутри гостевой Fedora. На Bazzite были доступны `/dev/kvm` и `/dev/dri/renderD128`. GPU оставался доступным рабочему столу хоста.

| Проверка | Результат |
| --- | --- |
| Vulkan на Bazzite | `Intel(R) Arc(tm) B390 (PTL)`, Vulkan 1.4.363, Mesa 26.3.1 |
| Vulkan в Fedora | `Virtio-GPU Venus (Intel(R) Arc(tm) B390 (PTL))`, интегрированный GPU, Vulkan 1.4.334, Mesa 26.2.8 |
| OpenGL ES внутри Android | SurfaceFlinger сообщил `Mesa, virgl (Mesa Intel(R) Arc(tm) B390 (PTL)), OpenGL ES 3.2 Mesa 26.0.8` |
| Vulkan внутри Android | Нативная проба через Android `libvulkan.so` открыла интегрированный GPU `8086:b080`, исполнила `vkCmdFillBuffer` и сверила все 4096 байт результата после ожидания fence |
| `cmd gpu vkjson` Android | Loader вернул `devices: [{}]` при работающем Vulkan. Для этого образа состояние Vulkan подтверждает нативная проба |

QEMU передаёт команды на Bazzite. Для OpenGL ES это VirGL, для Vulkan — Venus через `virgl_render_server`. Weston в виртуальной машине использовал Pixman. Его режим композиции и драйвер рендеринга в Android измерялись отдельно. На этом стенде подтверждена графическая цепочка, доступная собственному тестовому коду. Установка Google Play, Brawl Stars, матч и игровая задержка остаются за пределами этих замеров. [Waydroid в VM](https://docs.waydro.id/faq/get-waydroid-to-work-through-a-vm) · [Руководство Mesa Venus](https://docs.mesa3d.org/drivers/venus.html)

## Подготовка Fedora

Используйте одноразовый x86-64 гость Fedora Cloud 45 с SSH-ключом для лабораторного пользователя. Проверяйте подписанные контрольные суммы Fedora при загрузке базового qcow2. В рабочем стенде SHA-256 исходного диска был `50bdc5e70f6a24f540932d15411c1c6ae9fcfa40fb990d876d83c5cc823b2ad0`. Установка пакетов внутри гостя и изменения Waydroid пишутся в отдельный qcow2-слой. [Fedora Cloud](https://fedoraproject.org/cloud/download/)

При подготовке стенда использовались следующие образы. Новую версию загружайте по ссылке из соответствующего OTA-манифеста и сверяйте SHA-256 с полем `id`.

| Компонент | Архив | SHA-256 проверенного архива |
| --- | --- | --- |
| Android | `lineage-20.0-20260927-VANILLA-waydroid_x86_64-system.zip` | `053552725bf4ae25e2d3f7e6f1947203294aa9d73dc17fe1f3abe646e5d3bd8a` |
| Vendor | `lineage-20.0-20261022-MAINLINE-waydroid_x86_64-vendor.zip` | `91663c337013145208b6c533d7e1fa2a915a9864ddc8fc56966f40cd759648ac` |

[OTA VANILLA](https://ota.waydro.id/system/lineage/waydroid_x86_64/VANILLA.json) · [OTA MAINLINE](https://ota.waydro.id/vendor/waydroid_x86_64/MAINLINE.json)

## Запуск QEMU на Bazzite

Нужны QEMU 11.0 или новее с модулем `virtio-gpu-gl`, EGL-headless и virglrenderer с поддержкой Venus. Для Intel `xe` Mesa требует Linux 6.16 или новее и `honor-guest-pat=on`. На Bazzite стенд использовал подписанные пакеты Fedora 45 QEMU 11.1.3 и virglrenderer 1.3.0, извлечённые в пользовательский каталог после `rpmkeys --checksig`. Для уже установленных QEMU и virglrenderer путь к исполняемому файлу и модулю можно взять из системы. [Требования Mesa для Venus](https://docs.mesa3d.org/drivers/venus.html#requirements)

Подготовьте `LAB` с диском гостя `guest.qcow2` и копией `OVMF_VARS.fd` под именем `vars.fd`. Для первого старта подключите отдельный cloud-init seed. На стенде `LAB/root` содержал извлечённые RPM. `/usr/libexec/virgl_render_server` — путь, с которым собран virglrenderer Fedora. `bwrap` предоставляет этот файл и локальные библиотеки процессу QEMU внутри отдельного пространства монтирования. Без helper Fedora распознавала виртуальное устройство, но `vkCreateInstance` завершался `VK_ERROR_OUT_OF_HOST_MEMORY`. [Сборка virglrenderer](https://android.googlesource.com/platform/external/virglrenderer/+/b943a15246ce5221a0097e0a7f4e9c0e8d3d4ba7/meson.build)

```bash
export LD_LIBRARY_PATH="$LAB/root/usr/lib64"
export QEMU_MODULE_DIR="$LAB/root/usr/lib64/qemu"
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.x86_64.json

bwrap --ro-bind / / --dev-bind /dev /dev --proc /proc \
  --bind "$LAB" "$LAB" --ro-bind "$LAB/root/usr/libexec" /usr/libexec -- \
  "$LAB/root/usr/bin/qemu-system-x86_64" \
  -name tapshift-gpu-venus -machine q35,memory-backend=mem \
  -object memory-backend-memfd,id=mem,size=4G \
  -accel kvm,honor-guest-pat=on -cpu host -smp 4 -m 4096 \
  -L "$LAB/root/usr/share/qemu" -no-user-config -nodefaults -boot strict=on \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.fd \
  -drive "if=pflash,format=raw,file=$LAB/vars.fd" \
  -drive "file=$LAB/guest.qcow2,if=virtio,format=qcow2" \
  -display egl-headless,rendernode=/dev/dri/renderD128 \
  -device virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true -device virtio-rng-pci \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:44275-:22 \
  -device virtio-net-pci,netdev=net0,romfile= \
  -serial "file:$LAB/serial.log" -monitor none -pidfile "$LAB/vm.pid"
```

Для извлечённого QEMU использовались модули Fedora `qemu-device-display-virtio-gpu-gl`, `qemu-device-display-virtio-gpu-pci-gl`, `qemu-ui-egl-headless` и virglrenderer той же Fedora 45. Установленный QEMU обычно получает свои модули и helper штатно. Для подключения к оболочке Fedora используйте SSH на локальный порт `44275`.

## Подготовка Android внутри гостя

Команды этого раздела выполняются в Fedora. Для нового гостя установите Waydroid, Weston, PipeWire с совместимым PulseAudio-сокетом, `android-tools`, `mesa-vulkan-drivers` и `vulkan-tools`. При первом запуске Waydroid выберите штатный образ VANILLA.

```bash
sudo dnf install waydroid weston pipewire pipewire-pulseaudio android-tools mesa-vulkan-drivers vulkan-tools
sudo waydroid init -c https://ota.waydro.id/system -v https://ota.waydro.id/vendor -s VANILLA
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.x86_64.json vulkaninfo --summary
```

Остановите сессию Waydroid, если она работает. В `/var/lib/waydroid/waydroid.cfg` внутри гостя добавьте в существующую секцию `[properties]` параметры валидированных HAL.

```ini
[properties]
persist.waydroid.multi_windows = true
ro.hardware.gralloc = gbm
ro.hardware.egl = mesa
ro.hardware.vulkan = virtio
```

Новые параметры читает генерируемый `waydroid_base.prop`. После правки примените конфигурацию штатной командой `upgrade --offline`. В минимальном госте audio socket пришлось поднять вручную. На обычной Fedora пользовательский PipeWire может уже обслуживать сокет. Для лабораторной сессии с ним и Weston запустите Android от имени обычного пользователя.

```bash
sudo waydroid upgrade --offline
sudo systemctl start waydroid-container
export WAYLAND_DISPLAY=tapshift-venus-test
weston --backend=headless --renderer=pixman --width=1280 --height=800 \
  --socket="$WAYLAND_DISPLAY" --debug --idle-time=0 >weston.log 2>&1 &
# Запустите эти два процесса, если в $XDG_RUNTIME_DIR/pulse/native ещё нет сокета.
pipewire >pipewire.log 2>&1 &
pipewire-pulse >pipewire-pulse.log 2>&1 &
waydroid session start
```

Во втором сеансе внутри Fedora убедитесь, что `waydroid status` показывает `RUNNING`. Для ADB возьмите IPv4 контейнера из этого вывода, выполните `adb connect IP:5555` внутри Fedora и подтвердите одноразовый RSA-запрос в интерфейсе лабораторного Android после сверки отпечатка. В headless-стенде окно подтверждения видно на снимке, полученном командой `sudo lxc-attach -P /var/lib/waydroid/lxc -n waydroid -- /system/bin/screencap -p > confirm.png`. После сверки нажмите видимую кнопку Allow в окне Android. При работе через SSH в одноразовом тестовом госте касание кнопки можно передать командой `sudo lxc-attach -P /var/lib/waydroid/lxc -n waydroid -- /system/bin/input tap X Y`, где `X Y` взяты со снимка этого окна. ADB остаётся внутри стенда.

## Измерение Android

Выполните `adb shell dumpsys SurfaceFlinger | grep '^GLES:'` на авторизованном устройстве. Для Vulkan используйте [нативную пробу](../tools/android-probe/vk_probe.c). Чтобы собрать её на x86-64 Linux, нужны GCC и официальные заголовки Vulkan. Команда читает оригинальный Android loader из лабораторного гостя, динамически связывает пробу с ним и использует Android linker64 при запуске. Пример выполняется в каталоге TapShift с доступом к авторизованному ADB-транспорту. В показанном VM-стенде этот транспорт доступен через SSH в Fedora. Исходник можно скопировать в гость и выполнить там те же команды.

```bash
lab_dir=$(mktemp -d)
trap 'rm -rf -- "$lab_dir"' EXIT
adb -s "$SERIAL" exec-out cat /system/lib64/libvulkan.so >"$lab_dir/libvulkan.so"
cc -Wall -Wextra -Werror -fPIE -pie -fno-stack-protector -fno-builtin -O2 -nostdlib \
  -Wl,--dynamic-linker=/system/bin/linker64,--allow-shlib-undefined \
  -o "$lab_dir/vk-probe" tools/android-probe/vk_probe.c "$lab_dir/libvulkan.so"
adb -s "$SERIAL" push "$lab_dir/vk-probe" /data/local/tmp/tapshift-vk-probe
adb -s "$SERIAL" shell chmod 755 /data/local/tmp/tapshift-vk-probe
adb -s "$SERIAL" shell /data/local/tmp/tapshift-vk-probe
adb -s "$SERIAL" shell rm /data/local/tmp/tapshift-vk-probe
```

Ожидаемый результат на проверенном стенде.

```text
device=Virtio-GPU Venus (Intel(R) Arc(tm) B390 (PTL))
vendor_id=32902
device_id=45184
vulkan=1.4.334
readback=4096 bytes match vkCmdFillBuffer pattern
```

Для оконного теста используйте [отдельное приложение OpenGL ES](../tools/android-probe/README.md) и `tools/measure-android.py`. Сохраняйте измерения рендеринга, скорости отображения и передачи видео отдельно от времени запуска контейнера и от игрового FPS.

## Проверка 120 Гц

Контрольный запуск использовал стандартную виртуальную частоту Weston 60 Гц. Для второго запуска сессию Waydroid пересоздали с тем же образом, размером окна и ускорением VirGL. В команду Weston добавили `--refresh-rate=120000`. Android получил новый режим от виртуального дисплея. Настройки частоты кадров самого приложения не менялись.

| Показатель | Контрольные 60 Гц | Запрос Weston 120 Гц |
| --- | ---: | ---: |
| Активная частота Android по `dumpsys display` | 60,000004 Гц | 120,00001 Гц |
| Колбэки рисования за один прогон | 904 за 15,012 с | 1802 за 15,005 с |
| Интервалы рисования p50 / p95 | 16,678 / 18,070 мс | 8,323 / 8,717 мс |
| Валидные интервалы показа поверхности SurfaceFlinger | 901 | 1798 |
| Интервалы показа p50 / p95 | 16,668 / 16,711 мс | 8,334 / 8,392 мс |

Окно диагностического OpenGL ES приложения было 424×597 в обоих прогонах. SurfaceFlinger и приложение использовали VirGL с Arc B390. Это интервалы виртуального композитора и отдельной синтетической нагрузки. Физический вывод на панель, end-to-end задержка и работа Brawl Stars при 120 Гц этим экспериментом не измерялись. [Обработка частоты вывода в Waydroid HWC](https://github.com/waydroid/android_hardware_waydroid/blob/lineage-20/hwcomposer/hwcomposer.cpp)

Сохранены исходные замеры стенда. [Замер 60 Гц](evidence/arc-b390/measurement-60.json) · [Замер 120 Гц](evidence/arc-b390/measurement-120.json) · [Вывод Vulkan-пробы](evidence/arc-b390/vulkan-readback.txt)
