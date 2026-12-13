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
adb -s "$SERIAL" uninstall io.github.pluseight8.tapshiftarm64
```

- **GLES** создаёт EGL pbuffer, записывает цвет в четыре пикселя и сверяет 16 байт через `glReadPixels`. Вывод содержит названия поставщика и рендерера и версию GLES. Программа сообщает ошибку при обнаружении известного программного рендерера.
- **RGBA** проверяет передачу данных с GPU на CPU через `AHardwareBuffer`. GLES записывает цвет `(23, 115, 209, 255)` в два отдельных буфера RGBA8 размером 220×4. После `glFinish` проба отображает каждый буфер на CPU и сверяет все 880 пикселей с учётом шага строки. Прогон с `CPU_READ_RARELY` служит контрольным для `CPU_READ_OFTEN`. Успешный вывод содержит `tapshift_cpu_read_rarely=pass`, `tapshift_cpu_read_often=pass`, `tapshift_rgba=pass` и `INSTRUMENTATION_CODE: -1`. При сбое вывод содержит этап и код ошибки либо координаты первого неверного пикселя. На Bazzite сверяйте `gles_renderer` с ожидаемым GPU.
- **Vulkan** выбирает встроенный или дискретный GPU, выполняет `vkCmdFillBuffer`, ждёт fence и сверяет по 4096 байт для двух разных шаблонов. По умолчанию память отображается на CPU после GPU-команды. С `-e cpu_prefill true` CPU записывает инвертированный шаблон перед GPU-командой, после чего проба снова отображает буфер и сверяет все слова. При несовпадении выводятся индекс первого слова, полученное и ожидаемое значения.
- **Combined** дважды выполняет GLES и Vulkan по очереди внутри одного ARM64-процесса. В каждом цикле проба создаёт заново и освобождает EGL-контекст, поверхность и экземпляр Vulkan. Первый цикл проверяет Vulkan без предварительной записи CPU, второй включает её. Успешный результат содержит `tapshift_combined=pass`, `combined_rounds=2`, `tapshift_gles=pass`, `tapshift_vulkan=pass` и `INSTRUMENTATION_CODE: -1`. При ошибке `combined_rounds` показывает число завершённых успешных циклов, `combined_error` указывает номер и причину сбоя. Поля отдельных API относятся к последнему запущенному циклу.

Сверяйте `gles_renderer`, `gles_version`, `vulkan_device` и `vulkan_version` с ожидаемыми GPU и версиями API. Значение `true` у `gles_software` или `vulkan_software` означает, что проба распознала программный рендерер и отклонила его. Отсутствие известного признака программного рендеринга само по себе не подтверждает работу конкретного GPU. Статус Google Play, игровой FPS и задержка измеряются отдельно.
