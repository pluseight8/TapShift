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

Время в выводе относится к вызову JNI внутри теста. Замеры игры, проверка графических API и статус Google Play выполняются отдельно.
