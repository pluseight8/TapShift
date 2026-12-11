# Запуск SurfaceFlinger после выбора EGL

Патч предназначен для гостевого образа Guesthouse на LineageOS 24 с целью `virtio_x86_64`. Он откладывает первый запуск SurfaceFlinger до выбора EGL и запуска аллокатора minigbm. После запуска Android сохраняет штатный порядок перезапуска службы. [Сборка гостевого образа](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/guest/android/README.md)

Перед сборкой гостевого образа примените патч в проекте `frameworks/native` исходного дерева LineageOS. Для нового набора ключей нужен отдельный профиль Android. Системный диск и диск данных существующего профиля связаны ключом шифрования.

```bash
patch_path="$(realpath tools/guesthouse-android/surfaceflinger-graphics-ready.patch)"
git -C "$ANDROID_SOURCE/frameworks/native" apply --check "$patch_path"
git -C "$ANDROID_SOURCE/frameworks/native" apply "$patch_path"
```

TapShift готовит совместимый диск локально из проверенного по SHA-256 образа Guesthouse от 23 ноября 2026 года. Он сверяет исходное содержимое и размер `surfaceflinger.rc`, применяет новую конфигурацию и сверяет SHA-256 всего логического диска перед записью QCOW2. При повторной подготовке TapShift убирает свои временные файлы, оставшиеся после прерывания. Диски уже созданных профилей сохраняются. Изменение охватывает `surfaceflinger.rc` и два байта его длины. Исходный образ загружает `/system` без AVB. Рецепт сохраняет параметры загрузки, подписи APK и режим SELinux исходного образа. Он привязан к этой версии диска. При переходе на новый образ код подготовки нужно пересмотреть. [Код подготовки](../../src/runtime/arm64/image.rs)
