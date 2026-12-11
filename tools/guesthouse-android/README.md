# Запуск SurfaceFlinger после выбора EGL

Патч предназначен для гостевого образа Guesthouse на LineageOS 24 с целью `virtio_x86_64`. Он откладывает первый запуск SurfaceFlinger до выбора EGL и запуска аллокатора minigbm. После запуска Android сохраняет штатный порядок перезапуска службы. [Сборка гостевого образа](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/guest/android/README.md)

Перед сборкой гостевого образа примените патч в проекте `frameworks/native` исходного дерева LineageOS. Для нового набора ключей нужен отдельный профиль Android. Системный диск и диск данных существующего профиля связаны ключом шифрования.

```bash
patch_path="$(realpath tools/guesthouse-android/surfaceflinger-graphics-ready.patch)"
git -C "$ANDROID_SOURCE/frameworks/native" apply --check "$patch_path"
git -C "$ANDROID_SOURCE/frameworks/native" apply "$patch_path"
```

На Bazzite с Arc B390 проверили изменение в автономной копии опубликованного гостевого диска. Сравнение дисков подтвердило изменение только файла `surfaceflinger.rc` и его длины. Тест использовал штатные механизмы проверки исходного гостя, где `/system` загружается без AVB. Оригинальный образ проверен по SHA-256 и остался прежним. Копия загрузилась в фоне, SurfaceFlinger стартовал один раз вслед за выбором Mesa и аллокатором, клиент D-Bus получил кадры 1920×1080. Проверка нового подписанного гостевого образа для поставки остаётся открытой.
