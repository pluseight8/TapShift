# Исправления графики и ARM64 в гостевом Android 17

Патч предназначен для гостевого образа Guesthouse на LineageOS 24 с целью `virtio_x86_64`. Он откладывает первый запуск SurfaceFlinger до выбора EGL и запуска аллокатора minigbm. После запуска Android сохраняет штатный порядок перезапуска службы. [Сборка гостевого образа](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/guest/android/README.md)

Патчи minigbm проверяют расширенные метаданные раскладки перед выделением общего буфера. Если ядро возвращает базовый ответ VirtIO, minigbm выбирает обычный буфер с синхронизацией передачи. Ошибки передачи и ожидания GPU возвращаются вызывающему коду. Для обычной текстуры R8 с плотной раскладкой передача использует mip-уровень 0.

Гостевой `virtio_x86_64` собирает модули RenderScript для Native Bridge из того же дерева AOSP. В используемом готовом архиве Digitalis этих ARM64-библиотек нет. Патч добавляет разницу между полным и сокращённым набором AOSP и явно включает `libRS_internal`, которую RenderScript загружает для вычислений на CPU. Проверено, что Make выбирает эти модули и что изменения совместимы с патчем `virtio_x86_64` Guesthouse. Сборка модулей и проверка ARM64 на новом образе ещё предстоят. [Состав AOSP](https://android.googlesource.com/platform/frameworks/libs/native_bridge_support/+/3d6ed1bcc2f0be54f92cf40458253647e8891176/native_bridge_support.mk#114) · [Состав архива Digitalis](https://github.com/DigitalisX64/platform_frameworks_libs_binary_translation/blob/5d66dd11/berberis_config.mk#L92-L168)

LineageOS пытается подключить [необязательный раздел VFAT](https://github.com/LineageOS/android_device_virt_virt-common/blob/5da818292d9a66cf282e909287fdab14eb80711b/services/preinstall_check/preinstall_check.cpp#L127-L128) с типом `firmware_file`, которого нет в политике SELinux. Для виртуальных устройств Guesthouse [патч](virt-common-firmware-path.patch) исключает это монтирование и убирает `/vendor/firmware_mnt` из путей поиска ядра и ueventd. Штатный путь `/vendor/firmware/`, политика SELinux и разметка диска сохраняются. Для образа с AVB пересоберите `vendor` и заново подпишите метаданные AVB. Патч рассчитан на устройства, которым не нужны файлы с отдельного раздела прошивок.

Перед сборкой примените патчи в дереве LineageOS. Сценарий проверяет ревизии четырёх проектов и совместимость патчей с исходниками. Для нового набора ключей нужен отдельный профиль Android. Системный диск и диск данных существующего профиля связаны ключом шифрования.

```bash
bash tools/guesthouse-android/apply-source-patches.sh "$ANDROID_SOURCE"
```

При запросе размера и шага строки minigbm выделяет временную текстуру. В этот момент размер с учётом выравнивания ещё неизвестен. Патч сохраняет формат, параметры использования и совместного доступа, а флаг `VIRTGPU_BLOB_FLAG_USE_MAPPABLE` запрашивает только для рабочего буфера, когда известна подходящая раскладка. Иначе при создании пробной текстуры RGBA8 размером 220×4 гостевое ядро отправляло `RESOURCE_MAP_BLOB` (0x208), а VirGL возвращал `EINVAL` при попытке отобразить GL-текстуру как буфер.

Для проверки соберите тест на Linux с компилятором C, pkg-config и заголовками libdrm. Тест вызывает код minigbm и подставляет ответы DRM для двух вариантов ядра. Он проверяет флаги, шаг строки, освобождение временного объекта, кэш и синхронизацию чтения.

```bash
tools/guesthouse-android/test-minigbm-layout.sh "$ANDROID_SOURCE/external/minigbm-upstream"
```

TapShift готовит совместимый диск локально из проверенного по SHA-256 образа Guesthouse от 23 ноября 2026 года. Он сверяет исходное содержимое и размер `surfaceflinger.rc`, применяет новую конфигурацию и сверяет SHA-256 всего логического диска перед записью QCOW2. При повторной подготовке TapShift убирает свои временные файлы, оставшиеся после прерывания. Диски уже созданных профилей сохраняются. Изменение охватывает `surfaceflinger.rc` и два байта его длины. Исходный образ загружает `/system` без AVB. Рецепт сохраняет параметры загрузки, подписи APK и режим SELinux исходного образа. Он привязан к этой версии диска. При переходе на новый образ код подготовки нужно пересмотреть. [Код подготовки](../../src/runtime/arm64/image.rs)

## Исходное дерево для отдельного образа

Опубликованный манифест Guesthouse содержит 1240 проектов. Дополнение закрепляет ревизии ещё 17 проектов, требуемых `virtio_x86_64` и его зависимостями. Ревизии дополнительных проектов выбраны по состоянию публичной ветки `lineage-24.0` на момент сборки исходного `/vendor`. Точный checkout автора для этих проектов неизвестен. [Манифест Guesthouse](https://files.ruxn.com/p/guesthouse/guesthouse-android-17-2026-11-23-manifest.xml)

Из корня TapShift подготовьте локальный манифест. Для `ANDROID_SOURCE` укажите новый каталог. `complete-source-manifest.py` принимает только опубликованный снимок с закреплённой SHA-256.

```bash
tapshift_repo="$PWD"
manifest_dir=$(mktemp -d)
curl --fail --location --proto '=https' --proto-redir '=https' \
  --output "$manifest_dir/guesthouse.xml" \
  https://files.ruxn.com/p/guesthouse/guesthouse-android-17-2026-11-23-manifest.xml
python3 tools/guesthouse-android/complete-source-manifest.py "$manifest_dir/guesthouse.xml" \
  > "$manifest_dir/default.xml"
git -C "$manifest_dir" init --quiet -b main
git -C "$manifest_dir" add default.xml
git -C "$manifest_dir" -c user.name='TapShift build' -c user.email='tapshift-build@localhost' \
  commit --quiet -m 'Pin Android build sources'
mkdir -- "$ANDROID_SOURCE"
cd -- "$ANDROID_SOURCE"
repo init -u "file://$manifest_dir" -b main
repo sync -c --detach
bash "$tapshift_repo/tools/guesthouse-android/apply-source-patches.sh" "$PWD"
```

`repo list --all` прочитал 1257 проектов. В чистом дереве проверена синхронизация `frameworks/native`, `external/minigbm-upstream` и трёх проектов `device/virt`. Патчи применились к закреплённым исходникам.

## Сборщик образа без microG

Штатный сборщик Guesthouse загружает microG Services и Companion. Патч TapShift исключает обе загрузки и оба пакета из состава продукта. При загрузке Android приложение `GuesthouseSetup` настраивает выключение долгим нажатием кнопки питания. Установка официального Google Play требует отдельного разрешённого канала Google. [Исходный сборщик Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/6afddf854a419fa19f6f19dc120952d07210cc07/guest/android/build.sh)

После подготовки дерева LineageOS создайте отдельную копию сборщика. Переменная `tapshift_repo` из предыдущего шага указывает на корень TapShift.

```bash
guesthouse_src=$(mktemp -d)
git -C "$guesthouse_src" init --quiet
git -C "$guesthouse_src" fetch --quiet --depth=1 https://github.com/ruxnlabs/guesthouse.git \
  6afddf854a419fa19f6f19dc120952d07210cc07
git -C "$guesthouse_src" checkout --quiet --detach FETCH_HEAD
patch_file="$tapshift_repo/tools/guesthouse-android/guesthouse-without-microg.patch"
git -C "$guesthouse_src" apply --check "$patch_file"
git -C "$guesthouse_src" apply "$patch_file"
```

Для контейнерной сборки используйте `$guesthouse_src/guest/android/Containerfile`. Смонтируйте подготовленное дерево LineageOS в `/src`, каталог `$guesthouse_src/guest/android` в `/guesthouse` и каталог собственных ключей в `/keys`. Два последних каталога доступны контейнеру для чтения. Команда `bash /guesthouse/build.sh` использует уже синхронизированное дерево. Целевой диск — `out/target/product/virtio_x86_64/disk-vda.img`. Полная сборка и загрузка этого варианта ещё не проверены. [Параметры контейнера и ключей](https://github.com/ruxnlabs/guesthouse/blob/6afddf854a419fa19f6f19dc120952d07210cc07/guest/android/README.md) · [Таргет диска](https://github.com/LineageOS/android_device_virt_virt-common/blob/5da818292d9a66cf282e909287fdab14eb80711b/build/tasks/01-diskimage.mk)

## Подготовка системных разделов для защищённого импорта

Этот этап выполняет сборщик образа. Нужны собственная сборка для `virtio_x86_64`, AOSP avbtool, otatools с `lpmake`, `lpunpack` и `lz4`, Python 3, OpenSSL, e2fsprogs, GNU coreutils, cpio и awk. Используйте отдельный ключ RSA 4096 для AVB. Закрытые ключи остаются у сборщика.

Передайте в `raw` исходные образы ext4 без AVB-футеров в обычном формате raw. Скрипт ожидает файлы `system.img`, `system_ext.img`, `system_dlkm.img`, `vendor.img`, `vendor_dlkm.img`, `product.img`, `odm.img`.

### Системный диск QCOW2

Для сборки целого диска добавьте в `raw` образы `boot.img`, `vendor_boot.img` и `recovery.img` того же продукта. Нужны заголовки boot v4, один vendor ramdisk и bootconfig закреплённого устройства virtio. Подготовьте отдельно пару ключа и сертификата подписи EFI, публичный сертификат должен быть зарегистрирован в OVMF гостя. Ключи и переменные UEFI хоста сборщику не нужны.

Установите sfdisk, qemu-img, mtools, sbsigntools и зависимости скрипта systemd ukify. Укажите пути к инструментам и ключам в окружении. Для переменных `AVBTOOL_PY`, `UNPACK_BOOTIMG_PY`, `UKIFY_PY` и `EFI_STUB` нужны соответственно AOSP `avbtool.py`, AOSP `unpack_bootimg.py`, скрипт `ukify` и `linuxx64.efi.stub`. Сборка выполняется без root.

```bash
export AVBTOOL_PY UNPACK_BOOTIMG_PY UKIFY_PY EFI_STUB
tools/guesthouse-android/build-verified-image.sh raw "$OTATOOLS" "$AVB_KEY" \
  "$EFI_DB_KEY" "$EFI_DB_CERT" android.qcow2
```

Команда создаёт новый диск GPT на 5 ГиБ, собирает разделы и initramfs, проверяет подписанный EFI-образ и сверяет итоговый QCOW2 с диском raw. Ей требуется дополнительное временное место для копий разделов и распаковки. Выходной файл создаётся только после проверок. В конце команда печатает SHA-256. Сборка использует новые соли AVB и UUID разделов. Для каждой сборки нужно сохранять её собственную контрольную сумму.

Параметры загрузки задаёт подписанный UKI. Скрипт переносит проверенный `vendor/bootconfig`, добавляет размер и хеш vbmeta и задаёт принудительную проверку dm-verity. Он не выставляет значение `androidboot.verifiedbootstate`. Для `/cache` создаётся пустой раздел ext4 с метками `cache_file`. В этом госте SELinux запрещает форматирование раздела самой службой mke2fs. Политика остаётся без изменений.

[Защищённый импорт в TapShift](../../docs/arm64-runtime.md#защищённый-импорт-на-bazzite-и-fedora) проверяет загрузку с переданными переменными OVMF. Образ для разработки с тестовыми ключами не предназначен для входа в аккаунт. Сертификация Google Play и право поставки GMS оформляются отдельно.

Проверка на Bazzite 45 с Intel Arc B390 прошла на локальных сборочных компонентах Android 17. Для неё использованы ядро и разделы закреплённого Guesthouse, исправленные init-файлы, собранная библиотека minigbm и APEX с локальной тестовой подписью. Команда собрала GPT и EFI с нуля. При первом запуске через AppImage 120 Гц и при повторном через обычный AppImage гостевая ОС подключила `/cache` и `/mnt/vendor/persist`, проверила семь разделов через dm-verity и штатно выключилась. Полная компиляция всего дерева LineageOS без microG остаётся отдельной проверкой.

### Раздельная проверка компонентов

Для проверки отдельных этапов используйте LZ4-архивы ramdisk из соответствующих boot и vendor_boot. Оба пути для результатов должны быть свободны.

```bash
tools/guesthouse-android/build-verity.sh raw "$OTATOOLS" "$AVBTOOL_PY" "$AVB_KEY" signed
tools/guesthouse-android/build-initramfs.sh "$RAMDISK_LZ4" "$VENDOR_RAMDISK_LZ4" "$OTATOOLS" initrd.cpio
(cd signed && sha256sum --check SHA256SUMS)
```

Первый скрипт работает с копиями разделов. Он проверяет файловые системы и конфигурацию SurfaceFlinger и прошивок, строит деревья хешей SHA-256, подписывает и проверяет `vbmeta.img`, затем распаковывает `super.img` размером 4 ГиБ и сверяет все семь разделов побайтно. Используется один слот без FEC. При изменении исходных init-файлов сверьте их содержимое перед обновлением закреплённых хешей.

Второй скрипт собирает несжатый initramfs для EFI из двух архивов newc и заключительного архива с fstab. Перед добавлением AVB для всех 14 записей ext4 и erofs скрипт сверяет SHA-256 исходного `fstab.virtio`. При обновлении Guesthouse проверьте также параметры шифрования `/data`, путь к ключам и записи `metadata`, `cache` и `persist` до изменения закреплённой суммы. Время файла fstab берётся из `SOURCE_DATE_EPOCH` или равно нулю.
