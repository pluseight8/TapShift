# Ввод в самостоятельной среде Android

На Bazzite 45 с Intel Arc B390 прошёл тест пути ввода от QEMU на ПК до Android-приложения. В одноразовой Fedora Cloud 45 работали QEMU 11.1.3 с KVM, Weston 15.0.1 на DRM и Waydroid 1.6.3 с официальным Android 13 VANILLA. Weston и диагностическое приложение сообщили об ускоренном OpenGL ES через `virgl (Mesa Intel(R) Arc(tm) B390 (PTL))`. Weston выбрал виртуальный выход 1280×800 при 75 Гц, Android сообщил режим 1280×800 при 74 Гц.

| Сценарий | События внутри Android | С момента события Android до обработчика | С момента события Android до выдачи команд GLES |
| --- | --- | ---: | ---: |
| Клавиатура | 4 выборки `key` | 6–14 мс | 20–29 мс |
| Указатель | 5 выборок `mouse` | 0–6 мс | 13–32 мс |
| Указатель, преобразованный в касание для диагностического пакета | 4 выборки `touch` | 1–8 мс | 15–40 мс |

Тестовый генератор передавал события в QEMU через локальный Unix-сокет QMP. Дальше события прошли через Virtio Keyboard и Tablet, libinput, Weston и Waydroid до Android Activity. Открытая диагностическая APK принимала ввод обычными Android callbacks, а логи читались через `logcat`. Результаты охватывают время внутри Android до выдачи команд отрисовки. Задержку от физического устройства до монитора, геймпад, Brawl Stars и матчи в этом тесте не измеряли. [Выборки](evidence/arc-b390/pc-input.json) · [Модель измерений](../tools/android-probe/README.md) · [QMP](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html#command-QMP-input-send-event)

Отдельный прогон загрузил ту же виртуальную среду в окне QEMU GTK через Wayland Bazzite с `-display gtk,gl=on`. Weston и Android снова показали рендерер Arc B390. Android зарегистрировал четыре выборки клавиатуры и три выборки мыши при 640×480. QMP использовался и в этом прогоне. Это подтверждает работу ускоренного гостя с оконным выводом, а путь физической клавиатуры через окно остаётся отдельной проверкой. [Выборки GTK](evidence/arc-b390/pc-input.json)

С SDL (`-display sdl,gl=on`, `SDL_VIDEODRIVER=x11`) в выделенном Xwayland на Bazzite события `xdotool` прошли через штатное окно QEMU. Android зарегистрировал четыре выборки клавиатуры и четыре выборки мыши при 1280×800 с VirGL на Arc B390. Клавиатурные выборки заняли 16–25 мс до выдачи команд GLES, указатель 20–26 мс. XTEST программно подавал события только выделенному окну. [Выборки SDL](evidence/arc-b390/pc-input.json)

## Повторение на лабораторной Fedora

Соберите [стенд Arc B390](arc-runtime-lab.md) с отдельным диском для проверки. Добавьте к команде QEMU следующие аргументы. Укажите сокет в закрытом каталоге лаборатории.

```bash
-device virtio-keyboard-pci -device virtio-tablet-pci \
  -qmp "unix:$LAB/qmp,server=on,wait=off"
```

Для Weston используйте DRM и GL. На выделенной виртуальной консоли Fedora Weston получает клавиатуру и указатель от libinput через seatd. Используйте один Wayland-сокет для Waydroid и Weston. Пример для одноразовой Fedora с уже открытым SSH-сеансом лабораторного пользователя.

```bash
sudo dnf install seatd
sudo systemctl start seatd
sudo test -S /run/seatd.sock
sudo openvt -c 2 -s -- env XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
  LIBSEAT_BACKEND=seatd weston --backend=drm --renderer=gl --shell=kiosk \
  --socket=tapshift-weston --no-config --idle-time=0
test -S "$XDG_RUNTIME_DIR/tapshift-weston"
sudo chgrp "$(id -gn)" "$XDG_RUNTIME_DIR/tapshift-weston"
sudo chmod 770 "$XDG_RUNTIME_DIR/tapshift-weston"
export WAYLAND_DISPLAY=tapshift-weston
```

Дождитесь появления каждого сокета перед следующей командой. Запустите сессию Waydroid по инструкции стенда, выключите отдельные окна тестовой сессии через `waydroid prop set persist.waydroid.multi_windows false`, перезапустите сессию и откройте `waydroid show-full-ui`. Соберите и установите только собственную [диагностическую APK](../tools/android-probe/README.md). Запустите нагрузку измерителем с включённым логированием ввода. Направьте в окно указатель и клавиатуру. Если лаборатория запущена с EGL-headless, используйте локальный QMP. После сообщения о соединении вызовите `qmp_capabilities`, затем отправьте отдельные команды `input-send-event` для перемещения указателя в центр, нажатия и отпускания левой кнопки и клавиши. У абсолютных координат QMP диапазон от 0 до 32767. [Waydroid](https://docs.waydro.id/usage/waydroid-prop-options) · [QMP InputEvent](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html#command-QMP-input-send-event)

Во втором прогоне включите преобразование указателя в касание для диагностического пакета.

```bash
waydroid prop set persist.waydroid.fake_touch io.github.pluseight8.tapshiftprobe
```

Перезапустите диагностическую Activity и повторите тест указателя. Показатель `input_ms.touch` подтверждает преобразование. Для очистки одноразовой сессии выполните `waydroid prop set persist.waydroid.fake_touch ""`. [Команды Waydroid](https://docs.waydro.id/usage/waydroid-prop-options)

## Варианты для разработки управления

| Решение | Что даёт для TapShift |
| --- | --- |
| Waydroid через Wayland | Прямой путь клавиатуры и мыши к Android, подтверждённый тестом. `fake_touch` преобразует ввод указателя для конкретного приложения. `uevent` разрешает прямой доступ Android к подключаемым устройствам. Поддержку выбранного физического геймпада и его осей нужно проверить отдельно. [Документация Waydroid](https://docs.waydro.id/usage/waydroid-prop-options) |
| Cuttlefish | Стандартный интерфейс разработчика передаёт экран и ввод через WebRTC. Его можно оценить как отдельную Android VM. Для пути без браузера нужен отдельный клиент дисплея и ввода. [Cuttlefish](https://source.android.com/docs/devices/cuttlefish) · [WebRTC](https://source.android.com/docs/devices/cuttlefish/webrtc) |
| AnvilDroid | Контроллер Waydroid под MIT с отдельным устройством Android и профилями управления. Лицензии сторонних компонентов указаны отдельно. [AnvilDroid](https://github.com/anvildroid/anvildroid) · [Руководство](https://anvildroid.github.io/guide.html) |
| Waydroid Helper | Проект GPL-3.0 с экспериментальным встроенным композитором Casilda и поддержкой геймпадов через форк libmanette. В нём также есть функции записи и воспроизведения ввода, которые выходят за правила TapShift. [Репозиторий](https://github.com/waydroid-helper/waydroid-helper) · [Управление](https://github.com/waydroid-helper/waydroid-helper/blob/main/docs/KEY_MAPPING.md) · [Casilda и libmanette](https://github.com/waydroid-helper) |

Для дальнейшего теста игры требуется подтверждённая среда с Google Play и правилами ввода правообладателя. Системные параметры и собственная APK проверяют транспорт ввода. Поддержку WASD и геймпада в игровом клиенте, а также допустимость преобразования ввода для него подтверждает отдельный тест в разрешённой среде. [Состояние интеграции Google Play](play-validation.md)
