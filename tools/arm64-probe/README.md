# Проверка ARM64 в Waydroid

В выделенной тестовой системе проверьте, что Package Manager выбрал `arm64-v8a` и код действительно исполняется. Проба сверяет результат ARM64 с вычислением Java. Проверяются поиск JNI-метода по имени и регистрация двух методов через `RegisterNatives`. У них одинаковая сигнатура `(JI)J`, но [`@CriticalNative`](https://developer.android.com/ndk/guides/jni-tips#faster-native-calls) принимает только числовые аргументы, без `JNIEnv*` и `jclass`. Это отдельная проверка соглашения о вызовах. Она не устанавливает, какие функции использует конкретная игра.

Соберите пакет в корне репозитория. Нужны JDK, Android SDK Platform 35, Build Tools 35.0.0, [Android NDK r29](https://developer.android.com/ndk/downloads) для Linux x86-64 и `zip`. Переменные `ANDROID_HOME` и `JAVA_HOME` должны указывать на установленные SDK и JDK.

```sh
ANDROID_NDK_HOME=/path/to/android-ndk-r29 bash tools/arm64-probe/build.sh /tmp/tapshift-arm64-probe.apk
```

По умолчанию Android распаковывает библиотеки при установке пробы. Для проверки прямой загрузки с `android:extractNativeLibs="false"` соберите второй вариант с несжатыми библиотеками и выравниванием 16 КиБ. Обе команды собирают собственный тестовый пакет TapShift из исходников.

```sh
ANDROID_NDK_HOME=/path/to/android-ndk-r29 bash tools/arm64-probe/build.sh /tmp/tapshift-direct.apk --no-extract
```

В тестовой сессии Waydroid с уже установленным ARM64-мостом подключите авторизованный локальный ADB. При необходимости используйте `waydroid adb connect` с установленными Android Platform Tools и подтвердите запрос в своей тестовой среде. В `adb devices` найдите адрес этой сессии. Значение `SERIAL` должно совпасть с IPv4 из `waydroid status` и портом `5555`.

```sh
adb -s "$SERIAL" install /tmp/tapshift-arm64-probe.apk
adb -s "$SERIAL" shell dumpsys package io.github.pluseight8.tapshiftarm64 | grep primaryCpuAbi
adb -s "$SERIAL" shell am instrument -w -e jni registered -e seed 734126251 -e rounds 200000 io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" uninstall io.github.pluseight8.tapshiftarm64
```

Каждая сборка подписывается своим временным ключом. Перед установкой пересобранной пробы удалите предыдущий экземпляр этого пакета. В тестовой среде с разрешённым доступом к Android shell можно вызвать пробу напрямую.

```sh
am instrument -w -e jni registered -e seed 734126251 -e rounds 200000 io.github.pluseight8.tapshiftarm64/.Arm64Probe
```

Для этих аргументов ожидаются `tapshift_arm64=pass`, `tapshift_jni=pass`, одинаковые `actual` и `expected`, `registered=22de775b7c40785`, `critical=6cfc05e05a0cfd76` и `INSTRUMENTATION_CODE: -1`. На Android 13 и новее проба дополнительно вызывает `@CriticalNative` по имени без `RegisterNatives`. Код Java проверяет результат `critical_by_name=c5e82870fe320e84`.

При сборке без NDK с помощью `clang` и `ld.lld` доступен только вызов по имени без `-e jni registered`. Такой APK не проходит полную проверку.

Время в выводе относится только к вычислению `fold`.

## Изоляция данных потоков ARM64

На Android 10 и новее запустите в Android shell отдельную проверку из сборки с NDK.

```sh
am instrument -w -e jni tls io.github.pluseight8.tapshiftarm64/.Arm64Probe
```

Два потока Java входят в ARM64 через JNI и создают по одному потоку через `pthread_create`. Все четыре потока сравнивают адреса `errno` и переменной ELF TLS, проверяют её начальное значение и выполняют по 4096 записей и чтений. Каждые 64 итерации они ждут друг друга. На ожидание в C отведено 8 секунд, на завершение потоков в Java — 15 секунд.

Успешный запуск возвращает `tapshift_tls=pass`, `tls_threads=2 Java + 2 pthread`, `tls_rounds=4096` и `INSTRUMENTATION_CODE: -1`. При ошибке смотрите `tls_error`. В обычном режиме и в графических проверках библиотека ELF TLS не загружается.

## Ошибки загрузчика ARM64

В Android shell запустите пробу из сборки с NDK.

```sh
am instrument -w -e jni loader io.github.pluseight8.tapshiftarm64/.Arm64Probe
```

Один поток вызывает `dlopen` для отсутствующей библиотеки, другой ищет отсутствующую функцию через `dlsym`. После синхронизации каждый проверяет имя в своей ошибке и повторно вызывает `dlerror()`, ожидая `NULL`. На оба потока отведено 15 секунд. Успешный результат содержит `loader_dlopen=pass`, `loader_dlsym=pass`, `tapshift_loader=pass` и `INSTRUMENTATION_CODE: -1`. При сбое смотрите `loader_error` и результаты обеих операций.

## Графика из ARM64

Сборка с NDK включает и графические пробы.

```sh
adb -s "$SERIAL" install /tmp/tapshift-arm64-probe.apk
adb -s "$SERIAL" shell am instrument -w -e gpu gles io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu rgba io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu vulkan io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu vulkan -e cpu_prefill true io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu combined io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu egl_window -e frames 240 io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu vulkan_window -e frames 240 io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" uninstall io.github.pluseight8.tapshiftarm64
```

- **GLES** создаёт EGL pbuffer, записывает цвет в четыре пикселя и сверяет 16 байт через `glReadPixels`. Вывод содержит названия поставщика и рендерера и версию GLES. Программа сообщает ошибку при обнаружении известного программного рендерера.
- **RGBA** проверяет передачу данных с GPU на CPU через `AHardwareBuffer`. GLES записывает цвет `(23, 115, 209, 255)` в два отдельных буфера RGBA8 размером 220×4. После `glFinish` проба отображает каждый буфер на CPU и сверяет все 880 пикселей с учётом шага строки. Прогон с `CPU_READ_RARELY` служит контрольным для `CPU_READ_OFTEN`. Успешный вывод содержит `tapshift_cpu_read_rarely=pass`, `tapshift_cpu_read_often=pass`, `tapshift_rgba=pass` и `INSTRUMENTATION_CODE: -1`. При сбое вывод содержит этап и код ошибки либо координаты первого неверного пикселя. На Bazzite сверяйте `gles_renderer` с ожидаемым GPU.
- **Vulkan** выбирает встроенный или дискретный GPU, выполняет `vkCmdFillBuffer`, ждёт fence и сверяет по 4096 байт для двух разных шаблонов. По умолчанию память отображается на CPU после GPU-команды. С `-e cpu_prefill true` CPU записывает инвертированный шаблон перед GPU-командой, после чего проба снова отображает буфер и сверяет все слова. При несовпадении выводятся индекс первого слова, полученное и ожидаемое значения.
- **Combined** дважды выполняет GLES и Vulkan по очереди внутри одного ARM64-процесса. В каждом цикле проба создаёт заново и освобождает EGL-контекст, поверхность и экземпляр Vulkan. Первый цикл проверяет Vulkan без предварительной записи CPU, второй включает её. Успешный результат содержит `tapshift_combined=pass`, `combined_rounds=2`, `tapshift_gles=pass`, `tapshift_vulkan=pass` и `INSTRUMENTATION_CODE: -1`. При ошибке `combined_rounds` показывает число завершённых успешных циклов, `combined_error` указывает номер и причину сбоя. Поля отдельных API относятся к последнему запущенному циклу.

Сверяйте `gles_renderer`, `gles_version`, `vulkan_device` и `vulkan_version` с ожидаемыми GPU и версиями API. Значение `true` у `gles_software` или `vulkan_software` означает, что проба распознала программный рендерер и отклонила его. Отсутствие известного признака программного рендеринга само по себе не подтверждает работу конкретного GPU. Статус Google Play, игровой FPS и задержка измеряются отдельно.

### Время кадров и воспроизведение звука

На Android 13 и новее запустите в Android shell две проверки [AChoreographer](https://developer.android.com/ndk/reference/group/choreographer). Оба варианта работают без окна. На каждом шаге поток ARM64 запрашивает следующий вызов через Android Looper.

```sh
am instrument -w -e gpu frame64 io.github.pluseight8.tapshiftarm64/.Arm64Probe
am instrument -w -e gpu vsync io.github.pluseight8.tapshiftarm64/.Arm64Probe
```

`frame64` проверяет `AChoreographer_postFrameCallback64`, а `vsync` получает предпочтительную временную шкалу кадра через `AChoreographer_postVsyncCallback`. Проба требует 121 возрастающую метку. Поле `clock_span_ns` охватывает 120 интервалов, `clock_max_interval_ns` содержит самый длинный интервал. Время вызова отличается от времени показа на мониторе.

Для проверки [AAudio](https://developer.android.com/ndk/guides/audio/aaudio/aaudio) нужен работающий выход звукового сервера до старта Waydroid. Проба отправляет только тишину в формате PCM 16 бит, 48 кГц, стерео. Доступа к микрофону нет.

```sh
am instrument -w -e audio write io.github.pluseight8.tapshiftarm64/.Arm64Probe
am instrument -w -e audio callback io.github.pluseight8.tapshiftarm64/.Arm64Probe
```

В первом случае ARM64 вызывает `AAudioStream_write`. Во втором звуковая служба запрашивает буферы у функции ARM64. Для `tapshift_audio=pass` проба должна передать хотя бы 48 000 кадров, а позиция чтения должна продвинуться на 24 000 или больше. Сверяйте `audio_xruns` отдельно. Проверка не измеряет задержку на физическом выходе.

### Кадры в Android Surface

Пробы `egl_window` и `vulkan_window` получают `ANativeWindow` из своей [Surface](https://developer.android.com/reference/android/media/ImageReader#getSurface()). Программа по очереди создаёт поверхности 321×175 и 640×360. Ширина первого буфера помогает проверить выравнивание строк. Аргумент `frames` задаёт от 1 до 240 кадров на каждую поверхность. По умолчанию программа отправляет восемь кадров.

* `egl_window` компилирует шейдеры OpenGL ES 3, рисует треугольник на всю поверхность и вызывает `eglSwapBuffers`.
* `vulkan_window` запрашивает [VK_KHR_android_surface](https://docs.vulkan.org/refpages/latest/refpages/source/vkCreateAndroidSurfaceKHR.html) и цепочку изображений. ARM64-код получает адреса функций у загрузчика Vulkan, записывает команды отрисовки и вызывает `vkQueuePresentKHR`. До двух отправок могут выполняться одновременно. Для каждого изображения выделяется [свой семафор показа](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html).

После каждой отправки Java получает следующий буфер через ImageReader. Проверяются размер, формат и цвет в 12 точках, включая границу областей и последнюю строку. Красный канал содержит порядковый номер кадра. При 240 кадрах правильный результат включает `egl_window_frames=480` или `vulkan_window_frames=480` и `INSTRUMENTATION_CODE: -1`. Приёмник читает только буферы самой пробы. Для сверки он ждёт каждый кадр. По длительности прогона нельзя оценить частоту вывода на монитор.

Для проверки вывода через SurfaceFlinger на **отдельном стенде с виртуальным экраном** добавьте `-e display true` к `egl_window` или `vulkan_window`. Этот режим открывает собственный SurfaceView на дисплее стенда. Проба отправляет одну последовательность из `frames` кадров. После последней отправки [PixelCopy](https://developer.android.com/reference/android/view/PixelCopy) проверяет 12 пикселей только в этой поверхности. `surface_view_last_frame` содержит последний подтверждённый номер. `display_mode_hz` описывает режим экрана, `submit_elapsed_ns` включает создание графических ресурсов и отправку кадров. Для оценки фактически показанных кадров нужны отдельные данные композитора.

### Установка и обновление с отдельным пакетом ARM64

Для проверки [Android App Bundle](https://developer.android.com/guide/app-bundle/app-bundle-format) укажите путь к [bundletool-all-1.18.3.jar](https://github.com/google/bundletool/releases/tag/1.18.3) в `BUNDLETOOL`. Нужны также NDK r29 и unzip. Сценарий сверяет SHA-256 инструмента, создаёт два набора пакетов пробы с общей одноразовой подписью и разными версиями нативного кода. Выберите выделенную тестовую систему Android 9+ без прежней установки `io.github.pluseight8.tapshiftarm64.delivery`. Для установки через ADB на этом стенде используйте команды ниже.

```bash
sets=$(mktemp -d)/sets
bash tools/arm64-probe/build.sh "$sets" --splits
pkg=io.github.pluseight8.tapshiftarm64.delivery
runner="$pkg/io.github.pluseight8.tapshiftarm64.Arm64Probe"
for n in 1 2; do
    java -jar "$BUNDLETOOL" install-apks --device-id="$SERIAL" --apks="$sets/probe-$n.apks"
    adb -s "$SERIAL" shell am instrument -w -e jni registered -e split "$n" "$runner"
    adb -s "$SERIAL" shell am instrument -w -e gpu egl_window "$runner"
    adb -s "$SERIAL" shell am instrument -w -e gpu vulkan_window "$runner"
done
adb -s "$SERIAL" uninstall "$pkg"
```

Проба требует отдельного пакета `config.arm64_v8a` и совпадения версии из Package Manager с числом из исполняемой ARM64-библиотеки. В первом прогоне ожидается `native_revision=1`, во втором — `native_revision=2`. Указание другой версии должно завершить проверку с ошибкой.

В изолированной Fedora 45 в Waydroid с Android 13 проверены установка и обновление обоих наборов через Android Package Manager. Для выбора пакетов использовался `bundletool extract-apks` с фактическими ABI, SDK 33, локалью и плотностью экрана тестовой системы. В обеих версиях прошли JNI, TLS, проверки загрузчика и графики. Тестовые пакеты не входят в дистрибутив и не проверяют правила выдачи Brawl Stars в Google Play.
