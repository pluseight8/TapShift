# Проверка ARM64 в Waydroid

Проба TapShift запускает библиотеку JNI, собранную только для `arm64-v8a`. Android должен установить пакет и загрузить AArch64 ELF в 64-битном процессе. Проверка сверяет результат 200 000 операций с независимым вычислением на Java и контрольным вычислением на стороне TapShift.

Соберите пакет в корне репозитория. Нужны JDK, Android SDK Platform 35, Build Tools 35.0.0, `clang`, `ld.lld` и `zip`. Переменные `ANDROID_HOME` и `JAVA_HOME` должны указывать на установленные SDK и JDK. При необходимости задайте пути к инструментам через `CLANG` и `LLD`.

```sh
bash tools/arm64-probe/build.sh /tmp/tapshift-arm64-probe.apk
```

В тестовой сессии Waydroid с уже установленным ARM64-мостом подключите авторизованный локальный ADB. При необходимости используйте `waydroid adb connect` с установленными Android Platform Tools и подтвердите запрос в своей тестовой среде. В `adb devices` найдите адрес этой сессии. Значение `SERIAL` должно совпасть с IPv4 из `waydroid status` и портом `5555`.

```sh
adb -s "$SERIAL" install /tmp/tapshift-arm64-probe.apk
tapshift pc check-arm64
adb -s "$SERIAL" uninstall io.github.pluseight8.tapshiftarm64
```

Каждая сборка подписывается своим временным ключом. Перед установкой пересобранной пробы удалите предыдущий экземпляр этого пакета. В стенде с разрешённым доступом к Android shell пробу также можно вызвать непосредственно, например `am instrument -w -e seed 734126251 -e rounds 200000 io.github.pluseight8.tapshiftarm64/.Arm64Probe`. Ожидаются `tapshift_arm64=pass`, одинаковые `actual` и `expected` и финальный `INSTRUMENTATION_CODE: -1`.

Время в выводе относится к вызову JNI внутри теста.

## Графика из ARM64

Чтобы добавить графические пробы в APK, задайте `ANDROID_NDK_HOME` с путём к Android NDK r29 для Linux x86-64 перед сборкой. NDK компилирует все библиотеки, включая CPU-пробу. [Android NDK](https://developer.android.com/ndk/downloads)

```sh
ANDROID_NDK_HOME=/path/to/android-ndk-r29 bash tools/arm64-probe/build.sh /tmp/tapshift-arm64-probe.apk
adb -s "$SERIAL" install /tmp/tapshift-arm64-probe.apk
adb -s "$SERIAL" shell am instrument -w -e gpu gles io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu rgba io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu vulkan io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" shell am instrument -w -e gpu vulkan -e cpu_prefill true io.github.pluseight8.tapshiftarm64/.Arm64Probe
adb -s "$SERIAL" uninstall io.github.pluseight8.tapshiftarm64
```

- **GLES** создаёт EGL pbuffer, записывает цвет в четыре пикселя и сверяет 16 байт через `glReadPixels`. Вывод содержит названия поставщика и рендерера и версию GLES. Программа сообщает ошибку при обнаружении известного программного рендерера.
- **RGBA** проверяет передачу данных с GPU на CPU через `AHardwareBuffer`. GLES записывает цвет `(23, 115, 209, 255)` в два отдельных буфера RGBA8 размером 220×4. После `glFinish` проба отображает каждый буфер на CPU и сверяет все 880 пикселей с учётом шага строки. Прогон с `CPU_READ_RARELY` служит контрольным для `CPU_READ_OFTEN`. Успешный вывод содержит `tapshift_cpu_read_rarely=pass`, `tapshift_cpu_read_often=pass`, `tapshift_rgba=pass` и `INSTRUMENTATION_CODE: -1`. При сбое вывод содержит этап и код ошибки либо координаты первого неверного пикселя. На Bazzite сверяйте `gles_renderer` с ожидаемым GPU.
- **Vulkan** выбирает встроенный или дискретный GPU, выполняет `vkCmdFillBuffer`, ждёт fence и сверяет по 4096 байт для двух разных шаблонов. По умолчанию память отображается на CPU после GPU-команды. С `-e cpu_prefill true` CPU записывает инвертированный шаблон перед GPU-командой, после чего проба снова отображает буфер и сверяет все слова. При несовпадении выводятся индекс первого слова, полученное и ожидаемое значения.

Каждая графическая проба выполняется отдельной Android-командой. Успех подтверждает выполнение конкретной операции через ARM64 в этой среде. Статус Google Play, игровой FPS и задержка измеряются отдельно.
