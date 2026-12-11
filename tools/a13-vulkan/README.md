# Vulkan для Teto на Android 13

Инструмент собирает пару библиотек для проверки Teto на Linux. ARM64-библиотека экспортирует штатные функции Android API 33 и регистрирует точки перехвата Native Bridge. Прокси x86‑64 связывается с настоящим Android-загрузчиком Vulkan. Динамические запросы `vkGetInstanceProcAddr` и `vkGetDeviceProcAddr` сохраняют маршалинг AOSP и используют адреса, которые вернул загрузчик.

## Исходники и инструменты

- Android NDK r29 `29.0.14206865` для Linux x86‑64, Python 3.11+, Git, GNU `readelf` и Go. Сборка проверена с Go 1.27.5.
- AOSP Native Bridge Support `3d6ed1bcc2f0be54f92cf40458253647e8891176` и Teto `b58cc4b6143cc4e93f3cf6b62d549616c9c4fcee`. [Native Bridge Support](https://android.googlesource.com/platform/frameworks/libs/native_bridge_support/+/3d6ed1bcc2f0be54f92cf40458253647e8891176) · [Teto](https://github.com/denialwm/teto/tree/b58cc4b6143cc4e93f3cf6b62d549616c9c4fcee)
- `registry/vk.xml` и каталоги `vulkan/`, `vk_video/` из `include/` Vulkan-Headers `ee4343a1f27d9faca189b9ac2c064254e23ba2e2`. В `vulkan/` добавляются `vk_android_native_buffer.h` и `vk_layer_interface.h` из `vulkan/include/vulkan/` `frameworks/native` `ae266dcb706d083868578cfedce381ef44488a07`. [Vulkan-Headers](https://android.googlesource.com/platform/external/vulkan-headers/+/ee4343a1f27d9faca189b9ac2c064254e23ba2e2) · [frameworks/native](https://android.googlesource.com/platform/frameworks/native/+/ae266dcb706d083868578cfedce381ef44488a07/vulkan/include/vulkan/)
- В том же дереве заголовков нужны `android-base/` из `include/` libbase `fef4173e19d97cd4b4fc09a06bccbf800d0d3937`, `cutils/` из `libcutils/include/` system/core `545d2487e38192a2ce25040897ced877cf6b4f53` и `log/` из `liblog/include/` system/logging `d35ba620451b28512f46ebb5421f783fd77968d5`. [libbase](https://android.googlesource.com/platform/system/libbase/+/fef4173e19d97cd4b4fc09a06bccbf800d0d3937/include/) · [system/core](https://android.googlesource.com/platform/system/core/+/545d2487e38192a2ce25040897ced877cf6b4f53/libcutils/include/) · [system/logging](https://android.googlesource.com/platform/system/logging/+/d35ba620451b28512f46ebb5421f783fd77968d5/liblog/include/)
- Штатный x86‑64 `libvulkan.so` из образа Android 13 и совпадающая с целевой сборкой Teto библиотека x86‑64 с SONAME `libberberis_arm64.so`. Порт Teto A13 называет фактическую библиотеку `libberberis_arm64_real.so`. [Порт Teto](https://github.com/YuryenUcahh/teto-waydroid-a13/blob/v1.0.0/BUILDING.md)

## Сборка

```bash
python3 tools/a13-vulkan/build.py \
  --nbs "$NBS_CHECKOUT" --teto "$TETO_CHECKOUT" \
  --registry "$VULKAN_HEADERS/registry/vk.xml" --include "$ANDROID_HEADERS" \
  --ndk "$ANDROID_NDK" --go "$(command -v go)" \
  --a13-loader "$ANDROID13_LIBVULKAN" --teto-runtime "$TETO_RUNTIME" \
  --output "$OUTPUT_DIRECTORY"
```

Выходной каталог создаётся после проверки. `host/libberberis_proxy_libvulkan.so` использует `libvulkan.so` и Teto x86‑64. В `guest/` находятся ARM64 `libvulkan.so` и VDSO для регистрации перехватов. В ранее проверенном образе использовался уже установленный VDSO Teto с тем же ABI. `SHA256SUMS` фиксирует библиотеки и список функций.

Скрипт сверяет 232 функции штатного загрузчика с обоими ABI NDK, проверяет ARM64-экспорты и регистрации и требует, чтобы все прямые ссылки Vulkan разрешались в штатном загрузчике. Прокси Vulkan собирается без `libvk2.so`. В старом порте другие прокси могут по-прежнему объявлять эту зависимость. Инструмент предназначен для разработки. Запуск Android и приложений требует проверки собранного образа.
