# Teto и Vulkan для Android 13

Инструмент собирает пару библиотек для проверки Teto на Linux. ARM64-библиотека экспортирует штатные функции Android API 33 и регистрирует точки перехвата Native Bridge. Прокси x86‑64 связывается с настоящим Android-загрузчиком Vulkan. Динамические запросы `vkGetInstanceProcAddr` и `vkGetDeviceProcAddr` сохраняют маршалинг AOSP и используют адреса, которые вернул загрузчик.

## Исходники и инструменты

- Android NDK r29 `29.0.14206865` для Linux x86‑64, Python 3.11+, Git, GNU `readelf` и Go. Сборка проверена с Go 1.27.5.
- AOSP Native Bridge Support `3d6ed1bcc2f0be54f92cf40458253647e8891176` и Teto `b58cc4b6143cc4e93f3cf6b62d549616c9c4fcee`. [Native Bridge Support](https://android.googlesource.com/platform/frameworks/libs/native_bridge_support/+/3d6ed1bcc2f0be54f92cf40458253647e8891176) · [Teto](https://github.com/denialwm/teto/tree/b58cc4b6143cc4e93f3cf6b62d549616c9c4fcee)
- `registry/vk.xml` и каталоги `vulkan/`, `vk_video/` из `include/` Vulkan-Headers `ee4343a1f27d9faca189b9ac2c064254e23ba2e2`. В `vulkan/` добавляются `vk_android_native_buffer.h` и `vk_layer_interface.h` из `vulkan/include/vulkan/` `frameworks/native` `ae266dcb706d083868578cfedce381ef44488a07`. [Vulkan-Headers](https://android.googlesource.com/platform/external/vulkan-headers/+/ee4343a1f27d9faca189b9ac2c064254e23ba2e2) · [frameworks/native](https://android.googlesource.com/platform/frameworks/native/+/ae266dcb706d083868578cfedce381ef44488a07/vulkan/include/vulkan/)
- В том же дереве заголовков нужны `android-base/` из `include/` libbase `fef4173e19d97cd4b4fc09a06bccbf800d0d3937`, `cutils/` из `libcutils/include/` system/core `545d2487e38192a2ce25040897ced877cf6b4f53` и `log/` из `liblog/include/` system/logging `d35ba620451b28512f46ebb5421f783fd77968d5`. [libbase](https://android.googlesource.com/platform/system/libbase/+/fef4173e19d97cd4b4fc09a06bccbf800d0d3937/include/) · [system/core](https://android.googlesource.com/platform/system/core/+/545d2487e38192a2ce25040897ced877cf6b4f53/libcutils/include/) · [system/logging](https://android.googlesource.com/platform/system/logging/+/d35ba620451b28512f46ebb5421f783fd77968d5/liblog/include/)
- Штатный x86‑64 `libvulkan.so` из целевого образа Android 13. Обе исходные библиотеки моста из [порта Teto](https://github.com/YuryenUcahh/teto-waydroid-a13/blob/v1.0.0/BUILDING.md) исключены из сборки.

## Сборка моста ARM64 → x86-64

`build-bridge.sh` собирает 132 исходных файла из указанной выше ревизии Teto. [Патч](teto-android13.patch) выпускается под [Apache 2.0](../a13-art/LICENSE). Используйте отдельное дерево сборки Android. Для хостовых инструментов нужны Linux x86-64, Bash, GNU tar, xargs и Clang с C++20. Для этой проверки использован Clang 23.1.6.

| Переменная | Содержимое |
| --- | --- |
| `ANDROID_NDK_HOME` | Корень NDK r29 |
| `ANDROID_HOME_33` | Исходники платформы `android-13.0.0_r75` с `bionic`, `libnativehelper`, `system/core`, `system/libbase`, `system/libprocinfo`, `system/logging` |
| `ANDROID_LIBS_33` | Каталог библиотек x86-64 целевого Android 13 с `libbase.so`, `liblog.so`, `libdl_android.so`, `libc.so`, `libdl.so`, `libm.so` |
| `HOST_LIBS` | Каталог `lib64` инструментов AOSP для Linux с `liblog.so` и `libc++.so`. Используется только при генерации кода |
| `CXX_HEADERS` | Два каталога из [Clang r584948](https://android.googlesource.com/platform/prebuilts/clang/host/linux-x86/+/29182889399818f97baa65ea238c80e8117981eb/clang-r584948/). В `platform-libcxx` поместите содержимое `include/c++/v1`, в `platform-config` файл `android_libc++/platform/x86_64/include/c++/v1/__config_site` |
| `JOBS` | Число одновременных компиляций. По умолчанию 2 |

Экспортируйте переменные из таблицы. В `TETO_A13_ZIP` укажите локальный [архив порта](https://github.com/YuryenUcahh/teto-waydroid-a13/releases/tag/v1.0.0), а в `BRIDGE_DIRECTORY` новый каталог в существующей папке.

```bash
bash tools/a13-vulkan/build-bridge.sh \
  "$TETO_CHECKOUT" "$NBS_CHECKOUT" "$TETO_A13_ZIP" "$BRIDGE_DIRECTORY"
TETO_RUNTIME="$BRIDGE_DIRECTORY/libberberis_arm64.so"
```

Сборка проверяет ревизии, заголовки Bionic и файлы после применения патча. Исходные деревья остаются без изменений. Для линковки из архива берётся только `libcxx.so`. При несовпадении SHA-256 с проверенным мостом `98f7daba500e15dd6e660ee94b87fd28b940b3f50fa437fadafb094829e13682` сборка прекращается. Для других ревизий и инструментов требуется повторная проверка совместимости.

### Совместимость с API 33

- [Bionic Android 13](https://android.googlesource.com/platform/bionic/+/android-13.0.0_r75/libc/platform/bionic/tls_defines.h) резервирует на x86-64 слоты TLS с 0 по 9. Мост использует штатный `TLS_SLOT_THREAD_ID` и не публикует данные гостя в несуществующем слоте 10. Диагностика гостевых регистров, зависящая от этого слота, на API 33 недоступна.
- У прокси `libc` из порта зафиксировано смещение `ThreadState.thread` 0x350. Новое поле `reservation_version` Teto сдвинуло его на 8 байт. Поле версии перенесено в свободный конец структуры. Проверки `static_assert` фиксируют размер и смещения. Контрольный вызов `pthread_join` трижды приводил к падению до исправления. После исправления [многопоточная проба](../arm64-probe/README.md) прошла трижды.
- Мост сохраняет политику проверки файловых дескрипторов Android. Убраны понижение уровня `fdsan`, распаковка библиотек средствами моста и настройка каталогов Qt внутри процесса. Загрузкой управляют Android и гостевой линкер. При ошибке загрузки сообщение остаётся доступным вызывающей стороне.

## Ошибки загрузчика ARM64

В [порте Teto A13](https://github.com/YuryenUcahh/teto-waydroid-a13/blob/v1.0.0/BUILDING.md) чтение и сброс `current_dlerror` уже используют смещение 240. Запись оставалась на 248, а 512-байтовый буфер начинался со смещения 256. В [Bionic Android 13](https://android.googlesource.com/platform/bionic/+/android-13.0.0_r75/libc/bionic/pthread_internal.h#148) буфер начинается с 248 и заканчивается перед указателем `bionic_tls` на 760.

При сборке `assemble.py` применяет [таблицу полей](linker-dlerror.S) только к гостевому `system/bin/arm64/linker64` из закреплённого архива. Clang собирает исходные и новые обращения для семи путей записи ошибки. Проверяются SHA-256 входного ELF, все 22 исходные инструкции и SHA-256 результата. При несовпадении сборка прекращается. Операция выполняется в новом каталоге и не затрагивает системный загрузчик хоста, APK или данные приложений.

В [двухпоточной проверке](../arm64-probe/README.md) на API 33 до исправления три прогона подряд теряли оба сообщения `dlerror`. После исправления на том же APK прошли 16 из 16 прогонов, включая три после остановки и повторного запуска службы. Отдельно проверены TLS и `errno`. Остальные приватные поля Bionic требуют сверки. Проба не определяет причину отказа Google Play для Brawl Stars.

## Сборка прокси Vulkan


```bash
python3 tools/a13-vulkan/build.py \
  --nbs "$NBS_CHECKOUT" --teto "$TETO_CHECKOUT" \
  --registry "$VULKAN_HEADERS/registry/vk.xml" --include "$ANDROID_HEADERS" \
  --ndk "$ANDROID_NDK_HOME" --go "$(command -v go)" \
  --a13-loader "$ANDROID13_LIBVULKAN" --teto-runtime "$TETO_RUNTIME" \
  --output "$OUTPUT_DIRECTORY"
```

Выходной каталог создаётся после проверки. `host/libberberis_proxy_libvulkan.so` использует `libvulkan.so` и Teto x86‑64. В `guest/` находятся ARM64 `libvulkan.so` и VDSO для регистрации перехватов. В ранее проверенном образе использовался уже установленный VDSO Teto с тем же ABI. `SHA256SUMS` фиксирует библиотеки и список функций.

Скрипт сверяет 232 функции штатного загрузчика с обоими ABI NDK, проверяет ARM64-экспорты и регистрации и требует, чтобы все прямые ссылки Vulkan разрешались в штатном загрузчике. Прокси Vulkan собирается без `libvk2.so`.

## Подготовка всех прокси для Waydroid 13

`stage.py` воспроизводит комплект из [офлайн-испытания Waydroid GAPPS](../../docs/arm64-runtime.md#google-play). Нужны Python 3.11+, GNU `readelf`, результат `build.py` и локальный ZIP [Teto A13 v1.0.0](https://github.com/YuryenUcahh/teto-waydroid-a13/releases/tag/v1.0.0) с SHA-256 `8a70cd0129ab9a6fedc3c53088ae031e9e3db0797df41e99990463080b085030`. Запустите из корня репозитория и укажите новый каталог в `STAGE`.

```bash
python3 -B tools/a13-vulkan/stage.py \
  --port "$TETO_A13_ZIP" --vulkan "$OUTPUT_DIRECTORY" --output "$STAGE"
(cd "$STAGE" && sha256sum --strict --check SHA256SUMS)
python3 -B tools/a13-vulkan/test_stage.py
```

Для 20 прокси x86-64 без импортов Vulkan скрипт меняет единственную зависимость `libvk2.so` на `libcxx.so` из того же порта. Оба имени занимают одинаковое число байт. Для самого Vulkan используются только пересобранные файлы из `build.py`. В выходном каталоге будут 21 библиотека в `host/`, одна ARM64-библиотека `guest/libvulkan.so` и `SHA256SUMS`. Скрипт проверяет зависимости ELF и SHA-256 всего списка файлов. Для проверенной сборки хеш списка равен `070103494d4f23a19732ac34325fdcc0b14898c60350f06c1bba200446a01c45`. Любое изменение байтов, включая отличия при пересборке, требует отдельной проверки.

Если сохранён исходный каталог испытания с 21 прокси и `guest-libvulkan.so` в корне, добавьте `--reference "$QA_DIRECTORY"` к команде подготовки. При такой сверке все 22 библиотеки совпали побайтово. Повторная подготовка дала идентичный результат.

Эта операция работает без root и собирает файлы в отдельном каталоге. Она не исполняет скрипты порта, не меняет Android, ART или системный overlay и не включает сам Native Bridge, его адаптер JNI и VDSO. В адаптере исходного порта остаются 16 заглушек Vulkan 1.4. Проверенные прокси их не импортируют. Доступность Brawl Stars в Google Play и работа игры на нативном драйвере Intel остаются непроверенными.

Для отдельной сборки API 33 с прямым вызовом Teto используйте [инструкцию сборки ART](../a13-art/README.md). Сценарий `assemble.py` объединяет проверенные прокси с пересобранными модулями ART и гостевыми библиотеками. Исходный адаптер и его заглушки в этом варианте исключены.
